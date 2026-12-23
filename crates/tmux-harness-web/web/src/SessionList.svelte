<script lang="ts">
  import { Bell, BellOff, History, Plus, Search, Unplug } from '@lucide/svelte'
  import { flip } from 'svelte/animate'
  import AgentMark from './AgentMark.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Usage from './Usage.svelte'
  import { windowKey } from './lib/hosts'
  import { motion, prefs } from './lib/prefs.svelte'
  import { grouped, sessions, stateLabel } from './lib/sessions.svelte'
  import { ago, shortPath } from './lib/timeline'
  import { windows } from './lib/windows.svelte'

  let { current, terminal, onterminal, onnew, onhistory, onpalette, onbell }: {
    current: string
    terminal: string
    onterminal: () => void
    onnew: () => void
    onhistory: () => void
    onpalette: () => void
    onbell: () => void
  } = $props()

  let now = $state(Date.now() / 1000)
  $effect(() => {
    const timer = setInterval(() => (now = Date.now() / 1000), 30_000)
    return () => clearInterval(timer)
  })
  let shells = $derived(windows.plain(sessions.all))
  let groups = $derived(grouped(sessions.all, sessions.hosts.map((h) => h.name)))
  let away = $derived(sessions.hosts.filter((h) => h.name && h.link !== 'live'))
  const command = /Mac|iPhone|iPad/.test(navigator.userAgent) ? '⌘ K' : 'Ctrl K'
</script>

<nav aria-label="Conversations">
  <header>
    <a class="home" href="#/"><img src="/logo.svg" alt="" width="36" height="36" /><h1>{sessions.host || 'tmux-harness'}</h1></a>
    <button class="plain icon" aria-label="Bell" aria-pressed={prefs.bell} title={prefs.bell ? 'The bell is on' : 'The bell is off'} onclick={onbell}>
      {#if prefs.bell}<Bell />{:else}<BellOff />{/if}
    </button>
    <button class="plain icon" aria-label="History" title="History" onclick={onhistory}><History /></button>
    <button class="primary icon" aria-label="New" title="New conversation" onclick={onnew}><Plus /></button>
  </header>
  <button class="find" onclick={onpalette}><Search /><span>Go to or do</span><kbd>{command}</kbd></button>
  {#if sessions.link === 'lost'}
    <p class="lost" role="status">Connection lost. Trying again. If it stays away, reload to sign in.</p>
  {/if}
  <div class="scroll">
    {#each groups as group (`${group.host}/${group.name}/${group.urgent}`)}
      <section>
        <h2 class={{ urgent: group.urgent }}>{#if sessions.several && !group.urgent}<b>{sessions.on(group.host)?.label}</b>{/if}{group.name}</h2>
        {#each group.sessions as s (s.id)}
          <a href="#/s/{encodeURIComponent(s.id)}" class={["row", s.state]} aria-current={s.id === current ? 'page' : undefined} animate:flip={{ duration: motion(350) }}>
            {#if s.id === current}<span class="picked"></span>{/if}
            <AgentMark agent={s.agent} color={s.color} phase={s.state} />
            <span class="title">{s.title || s.windowName}</span>
            <span class="when">{s.since ? ago(s.since, now) : ''}</span>
            <span class="snippet">{s.dialog?.question || s.lastSnippet || shortPath(s.cwd)}</span>
            <span class="meta">
              <span>{s.label ?? s.agent} in {shortPath(s.cwd).split('/').at(-1)}{group.urgent && sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}</span>
              <span class="state">{s.state ? stateLabel[s.state] : ''}</span>
            </span>
          </a>
        {/each}
      </section>
    {:else}
      <p class="none">{sessions.link === 'live' ? 'No agent is running in tmux.' : 'Connecting.'}</p>
    {/each}
    {#if windows.all.length}
      <section>
        <div class="heading"><h2>Terminals</h2><button class="plain icon" aria-label="New terminal" title="New terminal" onclick={onterminal}><Plus /></button></div>
        {#each shells as w (w.id)}
          <a class="row" href="#/t/{windowKey(w.id)}" aria-current={windowKey(w.id) === terminal ? 'page' : undefined}>
            {#if windowKey(w.id) === terminal}<span class="picked"></span>{/if}
            <span class="glyph"><ProgramIcon of={w.command} /></span>
            <span class="title">{w.name}</span>
            <span class="when">{w.sessionName}:{w.index}</span>
            <span class="snippet">{w.command}{sessions.several ? ` on ${sessions.on(w.host)?.label}` : ''} in {shortPath(w.cwd)}</span>
          </a>
        {/each}
      </section>
    {/if}
    {#each away as h (h.name)}
      <p class="away" title={h.problem}><Unplug />{h.link === 'connecting' ? `Connecting to ${h.label}` : (h.problem ?? `Lost ${h.label}. Trying again.`)}</p>
    {/each}
    <!-- A phone has no board: the list is its start page -->
    <div class="limits"><Usage /></div>
  </div>
</nav>

<style>
  nav { display: flex; flex-direction: column; min-height: 0; border: 1px solid var(--edge); border-radius: 22px; background: var(--pane); box-shadow: var(--shadow); overflow: hidden; }
  header { display: flex; align-items: center; gap: 0.25rem; padding: 0.9rem 0.9rem 0.6rem 1rem; }
  .home { display: flex; flex: 1; align-items: center; gap: 0.6rem; min-width: 0; border-radius: 10px; color: inherit; text-decoration: none; }
  .home img { transition: rotate 0.6s var(--spring); }
  .home:hover img { rotate: -8deg; }
  h1 { min-width: 0; overflow: hidden; text-overflow: ellipsis; font-size: 1.2rem; }
  button[aria-pressed='true'] { color: var(--waiting); }
  .find { justify-content: flex-start; margin: 0 0.9rem 0.5rem; padding-right: 0.5rem; background: var(--well); color: var(--quiet); }
  .find span { flex: 1; text-align: left; }
  .lost { margin: 0 0.9rem 0.5rem; padding: 0.6rem 0.8rem; border-radius: 12px; background: color-mix(in oklab, var(--failed) 20%, transparent); font-size: 0.9rem; }
  .scroll { flex: 1; min-height: 0; overflow-y: auto; padding: 0 0.6rem 1rem; }
  .none { padding: 0.75rem; color: var(--quiet); }
  h2 { padding: 0.8rem 0.6rem 0.35rem; color: var(--quiet); font-size: 0.88rem; font-weight: 600; letter-spacing: 0; }
  .heading { display: flex; align-items: center; justify-content: space-between; margin-top: 0.3rem; }
  .glyph { display: grid; grid-row: 1 / 3; place-items: center; width: 2.4rem; height: 2.4rem; border-radius: 13px; background: var(--well); color: var(--link); }
  h2 b { margin-right: 0.5rem; padding: 0.1rem 0.5rem; border-radius: 7px; background: color-mix(in oklab, var(--link) 16%, transparent); color: var(--text); font-weight: 650; }
  .away { display: flex; align-items: center; gap: 0.6rem; margin-top: 0.4rem; padding: 0.35rem 0.7rem; color: var(--quiet); font-size: 0.875rem; overflow-wrap: anywhere; }
  .away :global(svg) { flex: none; }
  h2.urgent { color: var(--waiting); }
  .row {
    position: relative; display: grid; grid-template-columns: auto minmax(0, 1fr) auto; column-gap: 0.75rem; align-items: center; isolation: isolate;
    padding: 0.65rem 0.7rem; border-radius: 16px; color: inherit; text-decoration: none; transition: background 0.15s;
  }
  .row :global(.mark) { grid-row: 1 / 4; align-self: start; margin-top: 0.2rem; }
  .row:hover { background: color-mix(in oklab, var(--quiet) 11%, transparent); }
  .picked { position: absolute; inset: 0; z-index: -1; border: 1px solid color-mix(in oklab, var(--state, var(--link)) 45%, transparent); border-radius: 16px; background: linear-gradient(100deg, color-mix(in oklab, var(--state, var(--link)) 24%, transparent), color-mix(in oklab, var(--state, var(--link)) 7%, transparent)); view-transition-name: picked; }
  .title, .snippet { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .title { font-weight: 650; }
  .when, .snippet, .meta { color: var(--quiet); font-size: 0.875rem; }
  .snippet, .meta { grid-column: 2 / -1; }
  .meta { display: flex; justify-content: space-between; gap: 0.75rem; white-space: nowrap; overflow: hidden; }
  .state { color: color-mix(in oklab, var(--state, var(--quiet)) 80%, var(--text)); font-weight: 600; }
  @media (max-width: 50rem) { nav { border: 0; border-radius: 0; } .find kbd { display: none; } }
  .limits { display: none; }
  @media (max-width: 50rem) { .limits { display: block; padding-block: 0.75rem; } }
</style>
