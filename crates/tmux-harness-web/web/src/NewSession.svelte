<script lang="ts">
  import ProgramIcon from './ProgramIcon.svelte'
  import { History } from '@lucide/svelte'
  import { onMount, untrack } from 'svelte'
  import HostPicker from './HostPicker.svelte'
  import { call, reason } from './lib/api'
  import { daemon, split } from './lib/hosts'
  import { touch } from './lib/layout'
  import { sessions } from './lib/sessions.svelte'
  import { shortPath } from './lib/timeline'
  import type { Agent, Dirs, Session } from './lib/types'

  let { host: first, agent: wanted, onclose, onopen, onresume }: { host: string; agent: string; onclose: () => void; onopen: (id: string) => void; onresume: (host: string) => void } = $props()

  let box: HTMLDialogElement
  let form: HTMLFormElement
  let finder: HTMLInputElement
  let host = $state(untrack(() => first))
  const folderKey = () => (host ? `folder ${host}` : 'folder')
  let agents = $state.raw<Agent[]>([])
  let agentId = $state('')
  let model = $state('')
  let tmux = $state('')
  let folder = $state(untrack(() => localStorage.getItem(folderKey())) ?? '~')
  let filter = $state('')
  let dirs = $state.raw<Dirs>()
  let problem = $state('')
  let busy = $state(false)

  let agent = $derived(agents.find((a) => a.id === agentId))
  let here = $derived(sessions.all.filter((s) => s.host === host))
  let tmuxSessions = $derived([...new Map(here.map((s) => [s.tmuxSession, s.tmuxSessionName || s.tmuxSession]))])
  // Where work goes on already is where a new conversation most often belongs
  let recent = $derived([...new Set(here.map((s) => s.cwd))].filter(Boolean).sort().slice(0, 8))

  onMount(() => {
    box.showModal()
    // A keyboard would cover half of the sheet
    if (touch()) box.focus()
    else finder.focus()
  })
  function keys(event: KeyboardEvent) {
    if (event.key !== 'Enter' || !(event.ctrlKey || event.metaKey)) return
    event.preventDefault()
    form.requestSubmit()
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
    dirs = undefined
    model = tmux = filter = problem = ''
    folder = localStorage.getItem(folderKey()) ?? '~'
  }

  $effect(() => {
    const path = daemon(host, `dirs?${new URLSearchParams({ path: folder, q: filter })}`)
    let current = true
    const timer = setTimeout(async () => {
      try {
        const answer = await call<Dirs>('GET', path)
        if (current) dirs = answer
      } catch (error) {
        if (current) problem = reason(error)
      }
    }, filter ? 150 : 0)
    return () => { current = false; clearTimeout(timer) }
  })

  function go(path: string) {
    folder = path
    filter = ''
  }

  async function start(event: SubmitEvent) {
    event.preventDefault()
    if (!agent || !dirs) return
    busy = true
    problem = ''
    try {
      const body = { agent: agent.kind, agentId: agent.id, cwd: dirs.current, model: model || undefined, tmuxSession: split(tmux)[1] || undefined }
      const session = sessions.put(host, await call<Session>('POST', daemon(host, 'sessions/new'), body))
      localStorage.setItem('agent', agent.id)
      localStorage.setItem(folderKey(), dirs.current)
      onopen(session.id)
    } catch (error) {
      problem = `Not started: ${reason(error)}`
      busy = false
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog bind:this={box} {onclose} onkeydown={keys} tabindex="-1" aria-labelledby="new-title">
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
            <option value="">The agent's default</option>
            {#each agent.models as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
          </select>
        </label>
      {/if}
      {#if tmuxSessions.length > 1}
        <label>tmux session
          <select bind:value={tmux}>
            <option value="">Let tmux choose</option>
            {#each tmuxSessions as [id, name] (id)}<option value={id}>{name}</option>{/each}
          </select>
        </label>
      {/if}
    </div>
    <div class="folder">
      <span>Folder: <code>{dirs?.displayPath ?? folder}</code></span>
      {#if recent.length}
        <div class="recent" role="group" aria-label="Folders in use">
          {#each recent as path (path)}<button type="button" title={shortPath(path)} onclick={() => go(path)}>{shortPath(path).split('/').at(-1) || path}</button>{/each}
        </div>
      {/if}
      <input bind:this={finder} bind:value={filter} placeholder="Filter the folders in it" aria-label="Filter folders" onkeydown={(e) => {
        if (e.key !== 'Enter' || e.ctrlKey || e.metaKey) return
        e.preventDefault()
        const [only] = dirs?.entries ?? []
        if (filter && only) go(only.path)
      }} />
      <div class="entries">
        {#if dirs?.parent && !filter}<button type="button" class="plain" onclick={() => go(dirs!.parent!)}>Up one level</button>{/if}
        {#each dirs?.entries ?? [] as d (d.path)}
          <button type="button" class="plain" onclick={() => go(d.path)}>{d.name}{#if d.isGitRepo}<small>git</small>{/if}</button>
        {:else}<p class="quiet">No folders here.</p>{/each}
      </div>
    </div>
    </div>
    {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
    <div class="actions">
      <button type="button" onclick={() => box.close()}>Cancel</button>
      <button class="primary" disabled={busy || !agent || !dirs}>{busy ? 'Starting' : 'Start'}</button>
    </div>
  </form>
</dialog>

<style>
  dialog { outline: none; }
  dialog[open] { display: flex; flex-direction: column; overflow: hidden; }
  .top { display: flex; align-items: center; justify-content: space-between; gap: 0.5rem; margin-bottom: 0.6rem; }
  h2 { margin: 0; }
  form { display: flex; flex-direction: column; gap: 0.6rem; min-height: 0; flex: 1; }
  /* Scrolls when the sheet is short, so that Start stays where it is */
  .fields { display: flex; flex: 1; flex-direction: column; gap: 0.6rem; min-height: 0; overflow-y: auto; }
  .fields > :global(*) { flex: none; }
  .actions { flex: none; margin-top: 0; }
  .pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr)); gap: 0.6rem; }
  .pair:empty { display: none; }
  label { display: grid; gap: 0.25rem; }
  fieldset { display: flex; flex-wrap: wrap; gap: 0.45rem; margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: 0.25rem; padding: 0; }
  .agent { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: flex; align-items: center; gap: 0.5rem; min-height: 2.6rem; padding: 0 0.9rem 0 0.7rem; border: 1px solid var(--edge); border-radius: 12px; background: var(--well); cursor: pointer; }
  .agent:has(:checked) { border-color: var(--agent-ink); background: color-mix(in oklab, var(--agent, var(--link)) 20%, var(--solid)); }
  .agent:focus-within { outline: 2px solid var(--link); outline-offset: 2px; }
  .agent input { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; opacity: 0; }
  .fields > .folder { display: flex; flex: 1 0 auto; flex-direction: column; gap: 0.4rem; overflow-wrap: anywhere; }
  .recent { display: flex; flex-wrap: wrap; gap: 0.35rem; }
  .recent button { max-width: 100%; min-height: 2rem; padding: 0 0.7rem; overflow: hidden; border-radius: 999px; font-size: 0.9rem; text-overflow: ellipsis; white-space: nowrap; }
  .entries { flex: 1 0 auto; height: 12rem; overflow-y: auto; border: 1px solid var(--edge); border-radius: 14px; padding: 0.25rem; background: var(--well); }
  .entries button { display: block; width: 100%; min-height: 30px; padding-block: 0.1rem; border-radius: 8px; text-align: left; overflow-wrap: anywhere; }
  @media (pointer: coarse) {
    .recent button, .entries button { min-height: 42px; }
  }
  .entries p { padding: 0.5rem; }
  small { margin-left: 0.5rem; color: var(--done); }
  :global(:root[data-phone]) dialog { width: 100%; max-width: 100%; height: 100dvh; max-height: 100dvh; margin: 0; padding: max(0.9rem, env(safe-area-inset-top)) 0.9rem max(0.75rem, env(safe-area-inset-bottom)); border: 0; border-radius: 0; }
  /* The folders take what is left, so what is above them stays low */
  :global(:root[data-phone]) .recent { flex-wrap: nowrap; overflow-x: auto; scrollbar-width: none; }
  :global(:root[data-phone]) .recent button { flex: none; }
  :global(:root[data-phone]) .fields > .folder { flex: 1 0 13rem; }
  :global(:root[data-phone]) .entries { flex: 1 1 0; height: auto; min-height: 6rem; }
  :global(:root[data-phone]) .actions button { flex: 1; min-height: 44px; }
</style>
