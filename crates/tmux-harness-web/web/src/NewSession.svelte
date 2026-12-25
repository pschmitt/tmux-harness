<script lang="ts">
  import ProgramIcon from './ProgramIcon.svelte'
  import { Folder, History } from '@lucide/svelte'
  import { onMount, tick, untrack } from 'svelte'
  import FolderPicker from './FolderPicker.svelte'
  import HostPicker from './HostPicker.svelte'
  import { call, reason } from './lib/api'
  import { daemon, split } from './lib/hosts'
  import { sendFirst } from './lib/first.svelte'
  import { nameOf, recentFolders } from './lib/folders'
  import { touch } from './lib/layout'
  import { sessions } from './lib/sessions.svelte'
  import { shortPath } from './lib/timeline'
  import type { Agent, Dirs, Session } from './lib/types'

  let { host: first, agent: wanted, onclose, onopen, onresume }: { host: string; agent: string; onclose: () => void; onopen: (id: string) => void; onresume: (host: string) => void } = $props()

  const MESSAGE = 'new message'
  let box: HTMLDialogElement
  let form = $state<HTMLFormElement>()
  let changer = $state<HTMLButtonElement>()
  let host = $state(untrack(() => first))
  const folderKey = () => (host ? `folder ${host}` : 'folder')
  let agents = $state.raw<Agent[]>([])
  let agentId = $state('')
  let model = $state('')
  let tmux = $state('')
  let folder = $state(untrack(() => localStorage.getItem(folderKey())) ?? '~')
  /** The folder list is over the sheet. */
  let choosing = $state(false)
  /** Chosen here, so that they stay to choose from. */
  let chosen = $state.raw<string[]>([])
  /** Where the last one was started, if that folder is still there. */
  let started = $state('')
  /** The host has said that there is such a folder. */
  let found = $state(false)
  /** Goes out once the agent has started. Kept while the sheet is closed. */
  let message = $state(localStorage.getItem(MESSAGE) ?? '')
  $effect(() => {
    if (message.trim()) localStorage.setItem(MESSAGE, message)
    else localStorage.removeItem(MESSAGE)
  })
  let problem = $state('')
  let busy = $state(false)

  let agent = $derived(agents.find((a) => a.id === agentId))
  let here = $derived(sessions.all.filter((s) => s.host === host))
  let tmuxSessions = $derived([...new Map(here.map((s) => [s.tmuxSession, s.tmuxSessionName || s.tmuxSession]))])
  // Where work goes on already is where a new conversation most often belongs
  let recent = $derived(recentFolders(started ? [...chosen, started] : chosen, here))

  onMount(() => {
    box.showModal()
    // A keyboard would cover half of the sheet
    if (touch()) box.focus()
    else changer?.focus()
  })
  function keys(event: KeyboardEvent) {
    if (choosing || event.key !== 'Enter' || !(event.ctrlKey || event.metaKey)) return
    event.preventDefault()
    form?.requestSubmit()
  }

  $effect(() => {
    const from = host
    void untrack(() => load(from))
  })
  async function load(from: string) {
    try {
      const answer = await call<Agent[] | { agents: Agent[] }>('GET', daemon(from, 'agents'))
      if (from !== host) return
      agents = Array.isArray(answer) ? answer : answer.agents
      const last = localStorage.getItem('agent')
      agentId = agents.find((a) => a.id === wanted)?.id ?? agents.find((a) => a.id === last)?.id ?? agents[0]?.id ?? ''
    } catch (error) {
      if (from === host) problem = reason(error)
    }
  }
  /** Agents, folders and tmux sessions are others there. */
  function moved() {
    agents = []
    chosen = []
    model = tmux = problem = started = ''
    folder = localStorage.getItem(folderKey()) ?? '~'
  }

  // What was kept may be gone by now: then it is the home
  $effect(() => {
    const path = daemon(host, `dirs?${new URLSearchParams({ path: folder, q: '\n' })}`)
    let current = true
    found = false
    void call<Dirs>('GET', path).then((answer) => {
      if (!current) return
      found = true
      folder = answer.current
      if (folder === localStorage.getItem(folderKey())) started = folder
    }, (error) => { if (current) problem = reason(error) })
    return () => { current = false }
  })

  function use(path: string) {
    folder = path
    chosen = [path, ...chosen.filter((c) => c !== path)]
    void leave()
  }
  async function leave() {
    choosing = false
    await tick()
    changer?.focus()
  }

  async function start(event: SubmitEvent) {
    event.preventDefault()
    if (!agent || !found) return
    busy = true
    problem = ''
    try {
      const body = { agent: agent.kind, agentId: agent.id, cwd: folder, model: model || undefined, tmuxSession: split(tmux)[1] || undefined }
      const session = sessions.put(host, await call<Session>('POST', daemon(host, 'sessions/new'), body))
      localStorage.setItem('agent', agent.id)
      localStorage.setItem(folderKey(), folder)
      if (message.trim()) void sendFirst(session, message.trim())
      message = ''
      localStorage.removeItem(MESSAGE)
      onopen(session.id)
    } catch (error) {
      problem = `Not started: ${reason(error)}`
      busy = false
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog bind:this={box} {onclose} oncancel={(e) => { if (choosing && e.target === box) { e.preventDefault(); void leave() } }} onkeydown={keys} tabindex="-1" aria-labelledby={choosing ? 'folder-title' : 'new-title'}>
  {#if choosing}<FolderPicker {host} {folder} onuse={use} onback={leave} />{:else}
  <div class="top"><h2 id="new-title">New conversation</h2><button type="button" class="plain" onclick={() => onresume(host)}><History />Resume one</button></div>
  <form bind:this={form} onsubmit={start}>
    <div class="fields">
    <HostPicker bind:host onchange={moved} />
    <fieldset>
      <legend>Agent</legend>
      {#each agents as a (a.id)}
        <label class="agent" style:--agent={a.color}>
          <input type="radio" name="agent" value={a.id} bind:group={agentId} onchange={() => (model = '')} />
          <ProgramIcon of={a.kind} />{a.label}
        </label>
      {/each}
    </fieldset>
    <div class="pair">
      {#if agent?.models?.length}
        <label>Model
          <select bind:value={model}>
            <option value="">Default</option>
            {#each agent.models as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
          </select>
        </label>
      {/if}
      {#if tmuxSessions.length > 1}
        <label>tmux session
          <select bind:value={tmux}>
            <option value="">Automatic</option>
            {#each tmuxSessions as [id, name] (id)}<option value={id}>{name}</option>{/each}
          </select>
        </label>
      {/if}
    </div>
    <div class="folder">
      <span id="new-folder">Folder</span>
      <button type="button" class="where" bind:this={changer} aria-label="Folder, {shortPath(folder)}" title="Choose another folder" onclick={() => (choosing = true)}>
        <Folder /><span class="names"><b>{nameOf(folder)}</b><small>{shortPath(folder)}</small></span><span class="change">Change</span>
      </button>
      {#if recent.length > 1 || (recent[0] && recent[0] !== folder)}
        <div class="recent" role="group" aria-label="Folders in use">
          {#each recent as path (path)}<button type="button" title={shortPath(path)} aria-pressed={path === folder} onclick={() => (folder = path)}>{nameOf(path)}</button>{/each}
        </div>
      {/if}
    </div>
    <label>First message
      <textarea bind:value={message} rows="2" placeholder="Optional. What should it do?" autocapitalize="sentences"></textarea>
    </label>
    </div>
    {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
    <div class="actions">
      <button type="button" onclick={() => box.close()}>Cancel</button>
      <button class="primary" disabled={busy || !agent || !found}>{busy ? 'Starting' : 'Start'}</button>
    </div>
  </form>
  {/if}
</dialog>

<style>
  dialog { outline: none; }
  dialog[open] { display: flex; flex-direction: column; overflow: hidden; }
  .top { display: flex; align-items: center; justify-content: space-between; gap: 0.5rem; margin-bottom: 0.6rem; }
  h2 { margin: 0; font-size: min(1.4rem, 5.6vw); white-space: nowrap; }
  .top button { padding-inline: 0.5rem; white-space: nowrap; }
  form { display: flex; flex-direction: column; gap: 0.6rem; min-height: 0; flex: 1; }
  /* Scrolls when the sheet is short, so that Start stays where it is */
  .fields { display: flex; flex: 1; flex-direction: column; gap: 0.6rem; min-height: 0; margin-inline: -1.5rem; padding-inline: 1.5rem; overflow-y: auto; }
  /* Room for the ring around the last field */
  .fields > :last-child { margin-bottom: 4px; }
  .fields > :global(*) { flex: none; }
  .actions { flex: none; margin-top: 0; }
  .pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr)); gap: 0.6rem; }
  .pair:empty { display: none; }
  label { display: grid; gap: 0.25rem; }
  fieldset { display: flex; flex-wrap: wrap; gap: 0.45rem; margin: 0; padding: 0; border: 0; }
  textarea { width: 100%; max-height: 14rem; padding: 0.6rem 0.9rem; border-radius: 16px; line-height: 1.45; resize: none; field-sizing: content; }
  legend { margin-bottom: 0.25rem; padding: 0; }
  .agent { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: flex; align-items: center; gap: 0.5rem; min-height: 2.6rem; padding: 0 0.9rem 0 0.7rem; border: 1px solid var(--edge); border-radius: 12px; background: var(--well); cursor: pointer; }
  .agent:has(:checked) { border-color: var(--agent-ink); background: color-mix(in oklab, var(--agent, var(--link)) 20%, var(--solid)); }
  .agent:focus-within { outline: 2px solid var(--link); outline-offset: 2px; }
  .agent input { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; opacity: 0; }
  .folder { display: grid; gap: 0.25rem; }
  .where { justify-content: flex-start; gap: 0.8rem; width: 100%; min-height: 3.6rem; padding: 0.4rem 0.9rem; border-radius: 16px; background: var(--well); text-align: left; }
  .where > :global(svg) { width: 1.35rem; height: 1.35rem; color: var(--link); }
  .names { display: grid; flex: 1; min-width: 0; line-height: 1.35; }
  .names > * { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  b { font-weight: 600; }
  small { color: var(--quiet); font-size: 0.85rem; }
  .change { color: var(--link); font-weight: 600; }
  /* To the edge of the sheet */
  .recent { display: flex; gap: 0.4rem; margin: 0.35rem -1.5rem 0; padding: 2px 1.5rem; overflow-x: auto; scrollbar-width: none; }
  .recent button { flex: none; max-width: 14rem; min-height: 2.2rem; padding: 0 0.9rem; border-radius: 999px; font-size: 0.92rem; }
  .recent [aria-pressed='true'] { border-color: transparent; background: color-mix(in oklab, var(--link) 24%, var(--solid)); color: var(--link); font-weight: 600; }
  @media (pointer: coarse) { .recent button { min-height: 2.6rem; } }
  :global(:root[data-phone]) dialog { width: 100%; max-width: 100%; height: 100dvh; max-height: 100dvh; margin: 0; padding: max(0.9rem, env(safe-area-inset-top)) 0.9rem max(0.75rem, env(safe-area-inset-bottom)); border: 0; border-radius: 0; }
  :global(:root[data-phone]) .actions button { flex: 1; min-height: 44px; }
</style>
