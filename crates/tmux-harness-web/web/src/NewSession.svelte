<script lang="ts">
  import ProgramIcon from './ProgramIcon.svelte'
  import { onMount, untrack } from 'svelte'
  import HostPicker from './HostPicker.svelte'
  import { call, reason } from './lib/api'
  import { daemon, split } from './lib/hosts'
  import { sessions } from './lib/sessions.svelte'
  import { shortPath } from './lib/timeline'
  import type { Agent, Dirs, Session } from './lib/types'

  let { host: first, onclose, onopen }: { host: string; onclose: () => void; onopen: (id: string) => void } = $props()

  let box: HTMLDialogElement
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

  onMount(() => box.showModal())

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
      agentId = agents.find((a) => a.id === last)?.id ?? agents[0]?.id ?? ''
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

<dialog bind:this={box} {onclose}>
  <h2>New conversation</h2>
  <form onsubmit={start}>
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
    <div class="folder">
      <span>Folder: <code>{dirs?.displayPath ?? folder}</code></span>
      <input bind:value={filter} placeholder="Filter the folders in it" aria-label="Filter folders" onkeydown={(e) => {
        if (e.key !== 'Enter') return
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
      {#if recent.length}
        <details>
          <summary>Folders in use</summary>
          {#each recent as path (path)}<button type="button" class="plain" onclick={() => go(path)}>{shortPath(path)}</button>{/each}
        </details>
      {/if}
    </div>
    {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
    <div class="actions">
      <button type="button" onclick={() => box.close()}>Cancel</button>
      <button class="primary" disabled={busy || !agent || !dirs}>{busy ? 'Starting' : 'Start'}</button>
    </div>
  </form>
</dialog>

<style>
  form { display: grid; gap: 0.9rem; }
  label { display: grid; gap: 0.25rem; }
  fieldset { display: flex; flex-wrap: wrap; gap: 0.45rem; margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: 0.25rem; padding: 0; }
  .agent { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: flex; align-items: center; gap: 0.5rem; min-height: 2.6rem; padding: 0 0.9rem 0 0.7rem; border: 1px solid var(--edge); border-radius: 12px; background: var(--well); cursor: pointer; }
  .agent:has(:checked) { border-color: var(--agent-ink); background: color-mix(in oklab, var(--agent, var(--link)) 20%, var(--solid)); }
  .agent:focus-within { outline: 2px solid var(--link); outline-offset: 2px; }
  .agent input { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; opacity: 0; }
  .folder { display: grid; gap: 0.4rem; overflow-wrap: anywhere; }
  .entries { height: 12rem; overflow-y: auto; border: 1px solid var(--edge); border-radius: 14px; padding: 0.3rem; background: var(--well); }
  .entries button, details button { display: block; width: 100%; text-align: left; overflow-wrap: anywhere; }
  .entries p { padding: 0.5rem; }
  small { margin-left: 0.5rem; color: var(--done); }
  summary { cursor: pointer; color: var(--quiet); }
</style>
