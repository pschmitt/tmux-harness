<script lang="ts">
  import { Bell, BellOff, History, PanelLeftClose, Pin, Plus, Search, Settings, SquareTerminal, Unplug } from '@lucide/svelte'
  import { flip } from 'svelte/animate'
  import { fade } from 'svelte/transition'
  import AgentMark from './AgentMark.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Rail from './Rail.svelte'
  import TaskCount from './TaskCount.svelte'
  import StateIcon from './StateIcon.svelte'
  import Usage from './Usage.svelte'
  import { takesFiles } from './lib/filedrop'
  import { windowKey, windowPlace } from './lib/hosts'
  import { phone } from './lib/layout'
  import { movable } from './lib/move.svelte'
  import { folded, motion, prefs, setSlim } from './lib/prefs.svelte'
  import { call, reason } from './lib/api'
  import { daemon, split } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { app, conversationMenu, pageMenu, terminalMenu } from './lib/menus'
  import { swipeAway } from './lib/swipeaway'
  import { grouped, headline, sessions, stateLabel, verdicts } from './lib/sessions.svelte'
  import { ago, shortPath } from './lib/timeline'
  import { toast } from './lib/toasts.svelte'
  import type { Session, State } from './lib/types'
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
  let news = $derived(headline(sessions.all))
  let shells = $derived(windows.plain(sessions.all))
  interface Entry { key: string; state: State; count?: number; s?: Session }
  let entries = $derived(grouped(sessions.all).flatMap(({ state, sessions: list }): Entry[] => [
    { key: state, state, count: list.length },
    ...list.map((s) => ({ key: s.id, state, s })),
  ]))

  /** What a row asks, to tell one question from the next. */
  const asked = (s: Session) => `${s.id} ${s.dialog?.id ?? s.since}`
  let questions = $derived(entries.flatMap((e) => (e.s && e.state === 'waiting' ? [asked(e.s)] : [])).join())
  /** Just after the questions moved or changed, a click may be meant for what was there before. */
  let moving = $state(false)
  $effect.pre(() => {
    void questions
    moving = true
    const timer = setTimeout(() => (moving = false), 600)
    return () => clearTimeout(timer)
  })
  let answered = $state('')
  async function answer(s: Session, action: string) {
    const question = (answered = asked(s))
    try {
      const [host, id] = split(s.id)
      await call('POST', daemon(host, `sessions/${encodeURIComponent(id)}/respond`), { action, dialogId: s.dialog?.id })
      // Asked again if the agent did not take it
      setTimeout(() => { if (answered === question) answered = '' }, 4000)
    } catch (error) {
      answered = ''
      toast(reason(error))
    }
  }
  let away = $derived(sessions.hosts.filter((h) => h.name && h.link !== 'live'))
  const command = /Mac|iPhone|iPad/.test(navigator.userAgent) ? '⌘ K' : 'Ctrl K'

  let scroll = $state<HTMLElement>()
  let terminals = $state<HTMLElement>()
  /** To the terminals in the list; with none to jump to, a new one. */
  const toTerminals = () => (terminals ? terminals.scrollIntoView({ block: 'start' }) : onterminal())
  /** Arrows go from row to row once one has the focus. */
  function rows(event: KeyboardEvent) {
    const by = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    if (!by || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    const all = [...scroll!.querySelectorAll<HTMLElement>('a.row')]
    const at = all.indexOf(event.target as HTMLElement)
    if (at < 0) return
    event.preventDefault()
    all[at + by]?.focus()
  }
</script>

{#snippet lost()}
  {#each away as h (h.name)}
    <p class="away" title={h.problem}><Unplug />{h.link === 'connecting' ? `Connecting to ${h.label}` : (h.problem ?? `Lost ${h.label}. Trying again.`)}</p>
  {/each}
{/snippet}

<nav aria-label="Conversations" {@attach context(pageMenu)}>
  {#if folded()}
    <Rail {current} {terminal} {shells} {onnew} {onpalette} />
  {:else}
    {#if phone.current}
      <!-- The list is the start page: its header says how things stand, not which computer serves it -->
      <header class={news.state}>
        <button class="plain news" title="To the top of the list" onclick={() => scroll?.scrollTo({ top: 0, behavior: motion(1) ? 'smooth' : 'auto' })}>
          <img src="/logo.svg" alt="" width="36" height="36" />
          <span role="status">
            {#if !sessions.all.length && sessions.link !== 'live'}
              <strong>Connecting</strong>
            {:else}
              <strong>{news.title}</strong>
              {#if news.rest || !sessions.several}<small>{news.rest}{sessions.several ? '' : `${news.rest ? ' on' : 'On'} ${sessions.host || 'this computer'}`}</small>{/if}
            {/if}
          </span>
        </button>
        <button class="plain icon" aria-label="Settings" title="Settings" onclick={() => app.start('settings')}><Settings /></button>
      </header>
    {:else}
    <header>
      <a class="home" href="#/"><img src="/logo.svg" alt="" width="36" height="36" /><h1>{sessions.host || 'tmux-harness'}</h1></a>
      <button class="plain icon" aria-label="Settings" title="Settings" onclick={() => app.start('settings')}><Settings /></button>
      <button class="plain icon" aria-label="Bell" aria-pressed={prefs.bell} title={prefs.bell ? 'The bell is on' : 'The bell is off'} onclick={onbell}>
        {#if prefs.bell}<Bell />{:else}<BellOff />{/if}
      </button>
      <button class="primary icon" aria-label="New" title="New conversation" onclick={onnew}><Plus /></button>
    </header>
      <!-- Not in the header, where the name of the computer needs the room -->
      <div class="tools">
        <button class="find" onclick={onpalette}><Search /><span>Go to or do</span><kbd>{command}</kbd></button>
        <button class="plain icon" aria-label="Resume" title="Resume a conversation (Alt H)" onclick={onhistory}><History /></button>
        <button class="plain icon" data-fold aria-label="Collapse the sidebar" title="Collapse the sidebar (Alt B)" onclick={() => setSlim(true, true)}><PanelLeftClose /></button>
      </div>
    {/if}
    {#if sessions.link === 'lost'}
      <p class="lost" role="status">Connection lost. Trying again. If it stays away, reload to sign in.</p>
    {/if}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="scroll" bind:this={scroll} onkeydown={rows}>
      <!-- One list, so that a row glides to its new group -->
      {#each entries as { key, state, count, s } (key)}
        <div class={["slot", state]} animate:flip={{ duration: motion(450) }} in:fade={{ duration: motion(250) }} {@attach context(() => s && conversationMenu(s))} {@attach swipeAway(() => s)}>
          {#if s}
            {#if s.id === current}<span class="picked"></span>{/if}
            <a href="#/s/{encodeURIComponent(s.id)}" class="row" {@attach movable(() => s!, false)} {@attach takesFiles(() => s!.id)} aria-current={s.id === current ? 'page' : undefined} title="{s.label ?? s.agent} in {shortPath(s.cwd)}, {s.tmuxSessionName || s.tmuxSession}:{s.windowIndex}">
              <AgentMark agent={s.agent} color={s.color} />
              <span class="title">{s.title || s.windowName}</span>
              <span class="when">{#if s.pinned}<Pin aria-label="Pinned" />{/if}{#if s.host}<b>{sessions.on(s.host)?.label}</b>{/if}<TaskCount session={s} /> {s.since ? ago(s.since, now) : ''}</span>
              {#if state === 'waiting' && s.dialog?.detail?.length}
                <span class="snippet">{s.dialog.title ?? s.dialog.question}<code>{s.dialog.detail.join('\n')}</code></span>
              {:else if state !== 'idle'}
                <span class="snippet">{s.dialog?.question || s.lastSnippet || shortPath(s.cwd)}</span>
              {/if}
            </a>
            {#if state === 'waiting' && s.dialog && verdicts(s.dialog).length}
              <div class="verdicts">
                {#each verdicts(s.dialog) as v, i (v.action)}
                  <button class={{ primary: i === 0 }} disabled={moving || answered === asked(s)} aria-label="{v.label}: {s.title || s.windowName}" onclick={() => answer(s, v.action)}>{v.label}</button>
                {/each}
              </div>
            {/if}
          {:else}
            <h2><StateIcon {state} label="" />{stateLabel[state]}<small>{count}</small></h2>
          {/if}
        </div>
      {:else}
        <p class="none">{sessions.link === 'live' ? 'No agent is running in tmux.' : 'Connecting.'}</p>
      {/each}
      {#if windows.all.length}
        <section bind:this={terminals}>
          <div class="heading"><h2>Terminals</h2><button class="plain icon" aria-label="New terminal" title="New terminal" onclick={onterminal}><Plus /></button></div>
          {#each shells as w (w.id)}
            <a class="row" {@attach context(() => terminalMenu(w))} href="#/t/{windowKey(w.id)}" aria-current={windowKey(w.id) === terminal ? 'page' : undefined}>
              {#if windowKey(w.id) === terminal}<span class="picked"></span>{/if}
              <span class="glyph"><ProgramIcon of={w.command} /></span>
              <span class="title">{w.name}</span>
              <span class="when">{windowPlace(w.sessionName, w.index)}</span>
              <span class="snippet">{w.command}{sessions.several ? ` on ${sessions.on(w.host)?.label}` : ''} in {shortPath(w.cwd)}</span>
            </a>
          {/each}
        </section>
      {/if}
      {#if !phone.current}
        {@render lost()}
      {:else}
        <!-- A phone has no board: the list is its start page -->
        <div class="limits"><Usage compact /></div>
        {#if away.length}
          <!-- One line at the end, as computers that sleep are nothing to act on -->
          <details class="asleep">
            <summary><Unplug /><span>Not connected: {away.map((h) => h.label).join(', ')}</span></summary>
            {@render lost()}
          </details>
        {/if}
      {/if}
    </div>
    {#if phone.current}
      <div class="bar" role="toolbar" aria-label="Actions">
        <button class="plain" onclick={onpalette}><Search /><span>Search</span></button>
        <button class="plain" onclick={toTerminals}><SquareTerminal /><span>Terminals</span></button>
        <button class="plain" aria-label="Resume" title="Resume a conversation" onclick={onhistory}><History /><span>Resume</span></button>
        <button class="plain new" aria-label="New" title="New conversation" onclick={onnew}><Plus /><span>New</span></button>
      </div>
    {/if}
  {/if}
</nav>

<style>
  /* Its own surface, in the theme's tint; what lies on it keeps its contrast */
  nav {
    --well: light-dark(oklch(0.965 0.018 var(--tint)), oklch(0.215 0.035 var(--tint)));
    --raised: light-dark(oklch(0.985 0.01 var(--tint)), oklch(0.39 0.05 var(--tint)));
    --quiet: light-dark(oklch(0.43 0.04 var(--hue)), oklch(0.8 0.028 var(--hue)));
    --working: light-dark(oklch(0.48 0.11 75), oklch(0.86 0.12 87));
    --done: light-dark(oklch(0.45 0.11 145), oklch(0.82 0.13 145));
    --failed: light-dark(oklch(0.48 0.17 20), oklch(0.8 0.11 18));
    --waiting: var(--failed);
  }
  nav { display: flex; flex-direction: column; min-height: 0; border: 1px solid var(--edge); border-radius: 22px; background: var(--side); box-shadow: var(--shadow); overflow: hidden; }
  header { display: flex; align-items: center; gap: 0.25rem; padding: 0.6rem 0.6rem 0.4rem 0.8rem; }
  .home { display: flex; flex: 1; align-items: center; gap: 0.6rem; min-width: 0; border-radius: 10px; color: inherit; text-decoration: none; }
  .home img { width: 2rem; height: 2rem; transition: rotate 0.6s var(--spring); }
  .home:hover img { rotate: -8deg; }
  h1 { min-width: 0; overflow: hidden; text-overflow: ellipsis; font-size: 1.15rem; }
  button[aria-pressed='true'] { color: var(--yellow); }
  .tools { display: flex; align-items: center; gap: 0.25rem; margin: 0 0.6rem 0.25rem; }
  .find { flex: 1; justify-content: flex-start; min-width: 0; padding-right: 0.5rem; background: var(--well); color: var(--quiet); }
  .find span { flex: 1; overflow: hidden; text-align: left; text-overflow: ellipsis; white-space: nowrap; }
  .lost { margin: 0 0.6rem 0.4rem; padding: 0.5rem 0.8rem; border-radius: 12px; background: color-mix(in oklab, var(--failed) 20%, transparent); font-size: 0.9rem; }
  .scroll { flex: 1; min-height: 0; overflow: hidden auto; padding: 0 0.6rem 0.75rem; }
  .none { padding: 0.75rem; color: var(--quiet); }
  h2 { padding: 0.35rem 0.6rem 0.15rem; color: var(--quiet); font-size: 0.88rem; font-weight: 600; line-height: 1.3; letter-spacing: 0; }
  .heading { display: flex; align-items: center; justify-content: space-between; margin-top: 0.3rem; }
  .glyph { display: grid; grid-row: 1 / 3; place-items: center; width: 2rem; height: 2rem; border-radius: 11px; background: var(--well); color: var(--link); }
  .away { display: flex; align-items: center; gap: 0.6rem; margin-top: 0.4rem; padding: 0.25rem 0.7rem; color: var(--quiet); font-size: 0.875rem; overflow-wrap: anywhere; }
  .away :global(svg) { flex: none; }
  .asleep { color: var(--quiet); font-size: 0.875rem; }
  .asleep summary { display: flex; align-items: center; gap: 0.6rem; min-height: 2.75rem; padding: 0 0.7rem; border-radius: 12px; list-style: none; }
  .asleep summary :global(svg) { flex: none; }
  .asleep summary span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .asleep .away { margin-top: 0; }
  .asleep .away :global(svg) { display: none; }
  .row {
    position: relative; display: grid; grid-template-columns: auto minmax(0, 1fr) auto; column-gap: 0.65rem; align-items: center; isolation: isolate;
    padding: 0.35rem 0.6rem; border-radius: 13px; color: inherit; line-height: 1.3; text-decoration: none; transition: background 0.15s;
  }
  .row :global(.mark) { grid-row: 1 / 3; align-self: start; width: 2rem; height: 2rem; margin-top: 0.1rem; border-radius: 11px; }
  .row:hover { background: color-mix(in oklab, var(--quiet) 11%, transparent); }
  .picked { position: absolute; inset: 0; z-index: -1; border: 1px solid color-mix(in oklab, var(--link) 45%, transparent); border-radius: 13px; background: linear-gradient(100deg, color-mix(in oklab, var(--link) 24%, transparent), color-mix(in oklab, var(--link) 7%, transparent)); view-transition-name: picked; }
  .title, .snippet { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .title { font-weight: 650; }
  .when, .snippet { color: var(--quiet); font-size: 0.875rem; }
  .when b { margin-right: 0.45rem; padding: 0.05rem 0.45rem; border-radius: 7px; background: color-mix(in oklab, var(--link) 16%, transparent); color: var(--text); font-weight: 600; }
  .snippet { grid-column: 2 / -1; }
  .slot h2 { display: flex; align-items: center; gap: 0.5rem; color: var(--state); font-weight: 700; }
  .slot h2 :global(svg) { width: 1.1rem; height: 1.1rem; }
  .slot h2 small { margin-left: auto; color: var(--quiet); font-weight: 400; }
  .slot.waiting .snippet { color: var(--text); white-space: pre-wrap; overflow-wrap: anywhere; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 10; line-clamp: 10; }
  .slot { position: relative; isolation: isolate; }
  /* Swiped: what it does comes in from the side it leaves free */
  .slot:has(> .row) { touch-action: pan-y pinch-zoom; }
  .slot:global(.going)::before, .slot:global(.going)::after {
    content: 'Close'; position: absolute; inset-block: 1px; width: 100vw; padding-inline: 1.25rem; border-radius: 13px; display: flex; align-items: center;
    background: color-mix(in oklab, var(--failed) 22%, transparent); color: var(--failed); font-weight: 650; transition: background 0.15s, color 0.15s;
  }
  .slot:global(.going)::before { right: calc(100% + 0.4rem); justify-content: flex-end; }
  .slot:global(.going)::after { left: calc(100% + 0.4rem); }
  .slot:global(.sure)::before, .slot:global(.sure)::after { background: var(--failed); color: var(--side); }
  .slot.waiting .row { padding-bottom: 0.2rem; }
  .slot.waiting code { display: block; margin-top: 0.15rem; padding: 0.2rem 0.55rem; border-radius: 9px; background: var(--well); }
  .verdicts { display: flex; gap: 0.5rem; padding: 0 0.6rem 0.25rem 3.25rem; }
  .verdicts button { min-height: 2rem; padding-block: 0.2rem; }
  .slot.idle .row { padding-block: 0.3rem; }
  .slot.idle .row :global(.mark) { grid-row: 1; width: 1.5rem; height: 1.5rem; margin: 0 0.25rem; border-radius: 8px; }
  .slot.idle .row :global(.mark svg) { width: 0.95rem; height: 0.95rem; }
  .slot.idle .title { color: var(--quiet); font-weight: 400; }
  .slot.idle .row[aria-current] .title { color: var(--text); }
  @media (pointer: coarse) {
    .verdicts { gap: 14px; }
    .verdicts button { min-width: 88px; min-height: 44px; }
    .slot.idle .row { min-height: 42px; }
  }
  :global(:root[data-phone]) nav { border: 0; border-radius: 0; }
  :global(:root[data-phone]) header { padding: 0.35rem 0.6rem 0.35rem 0.5rem; }
  .news { flex: 1; justify-content: flex-start; gap: 0.7rem; min-width: 0; min-height: 3.25rem; padding: 0.2rem 0.5rem; text-align: left; }
  .news img { flex: none; width: 2.25rem; height: 2.25rem; }
  .news span { display: grid; min-width: 0; line-height: 1.25; }
  .news strong, .news small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .news strong { font-size: 1.3rem; font-weight: 750; letter-spacing: -0.01em; }
  header:is(.waiting, .error) strong { color: var(--state); }
  .news small { color: var(--quiet); font-size: 0.9rem; font-weight: 400; font-variant-numeric: tabular-nums; }
  .limits { padding-block: 0.75rem; }
  .bar { display: flex; flex: none; padding: 0.15rem 0.35rem env(safe-area-inset-bottom); border-top: 1px solid var(--edge); }
  .bar button { flex: 1; flex-direction: column; gap: 0.1rem; min-width: 0; min-height: 3rem; padding: 0.2rem; font-size: 0.75rem; line-height: 1.2; }
  .bar button :global(svg) { width: 1.3rem; height: 1.3rem; }
  .bar .new { color: var(--link); font-weight: 650; }
</style>
