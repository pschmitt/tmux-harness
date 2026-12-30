<script lang="ts">
  import Away from './Away.svelte'
  import { Bell, BellOff, CloudOff, Gauge, History, PanelLeftClose, Pin, Plus, Search, Settings, SquareTerminal, Unplug, Check, X } from '@lucide/svelte'
  import HostIcon from './HostIcon.svelte'
  import { flip } from 'svelte/animate'
  import { cubicOut } from 'svelte/easing'
  import { crossfade, fade } from 'svelte/transition'
  import AgentMark from './AgentMark.svelte'
  import FoldHead from './FoldHead.svelte'
  import MoveBar from './MoveBar.svelte'
  import { hops } from './lib/hop.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Rail from './Rail.svelte'
  import Shelf from './Shelf.svelte'
  import TaskCount from './TaskCount.svelte'
  import PartIcon from './PartIcon.svelte'
  import Usage from './Usage.svelte'
  import { Asking } from './lib/asking.svelte'
  import { takesFiles } from './lib/filedrop'
  import { awayRows, windowKey, windowPlace } from './lib/hosts'
  import { clock, offline } from './lib/offline.svelte'
  import { longPress } from './lib/longpress'
  import { movable } from './lib/move.svelte'
  import { fold, folded, motion, prefs, setSlim } from './lib/prefs.svelte'
  import { context } from './lib/menu.svelte'
  import { app, conversationMenu, pageMenu, terminalMenu } from './lib/menus'
  import { arrange, nudge, reorder, sortable } from './lib/reorder.svelte'
  import { leave } from './lib/leave'
  import { swipeAway } from './lib/swipeaway'
  import { grouped, partLabel, sessions, verdicts, type Part } from './lib/sessions.svelte'
  import { ago, shortPath } from './lib/timeline'
  import type { Session, State } from './lib/types'
  import { windows } from './lib/windows.svelte'

  let { current, terminal, drawer = false, onnew, onhistory, onpalette, onbell }: {
    current: string
    terminal: string
    /** On a phone, where it opens over the page. */
    drawer?: boolean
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
  interface Entry { key: string; part: Part; state: State; count?: number; s?: Session }
  let live = $derived(grouped(sessions.all).flatMap(({ part, sessions: list }): Entry[] => [
    { key: part, part, state: part === 'quick' ? 'idle' : part, count: list.length },
    ...(prefs.parts.includes(part) ? [] : list.map((s) => ({ key: s.id, part, state: s.state ?? 'idle', s }))),
  ]))
  let terminals = $derived(windows.plain(sessions.all))
  /** As they are; while a row is dragged, as they were. */
  function steady<T>(now: () => T) {
    let last: T
    return () => (reorder.on && last ? last : (last = now()))
  }
  const steadyEntries = steady(() => live)
  const steadyShells = steady(() => terminals)
  let entries = $derived(steadyEntries())
  let shells = $derived(steadyShells())

  const asking = new Asking()
  /** The start page has the commands and answers itself. */
  let beside = $derived(!!(current || terminal))
  let away = $derived(awayRows(sessions.away))
  const command = /Mac|iPhone|iPad/.test(navigator.userAgent) ? '⌘ K' : 'Ctrl K'

  let scroll = $state<HTMLElement>()
  /** Arrows go from row to row once one has the focus. */
  function rows(event: KeyboardEvent) {
    const by = ({ ArrowDown: 1, ArrowUp: -1 } as const)[event.key as 'ArrowDown']
    if (by && event.shiftKey && !event.altKey && !event.ctrlKey && !event.metaKey) {
      event.preventDefault()
      return nudge(event.target as HTMLElement, by)
    }
    if (!by || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    const all = [...scroll!.querySelectorAll<HTMLElement>('a.row')]
    const at = all.indexOf(event.target as HTMLElement)
    if (at < 0) return
    event.preventDefault()
    all[at + by]?.focus()
  }
  /** In the drawer the mark of what is open goes to its new row by itself: a view transition has no part of a dialog. */
  const [send, receive] = crossfade({ duration: () => motion(240), easing: cubicOut, fallback: (node) => fade(node, { duration: motion(200) }) })
</script>

<nav class={{ drawer }} aria-label="Conversations" {@attach context(pageMenu)}>
  {#if folded()}
    <Rail {current} {terminal} {shells} {onnew} {onpalette} {onhistory} {onbell} />
  {:else}
    <header>
      <a class="home" href="#/" aria-label="Overview" title="Overview" aria-current={beside ? undefined : 'page'}><img src="/logo.svg" alt="" width="36" height="36" /></a>
      <button class="find" onclick={onpalette}><Search /><span>Search</span>{#if !drawer}<kbd>{command}</kbd>{/if}</button>
      <button class="primary icon" aria-label="New" title="New conversation or terminal (Alt N). Hold it for a terminal at once" onclick={onnew} {@attach longPress(() => app.newTerminal())}><Plus /></button>
    </header>
    {#if sessions.link === 'lost'}
      <div class="lost"><Away text={offline.says} card /></div>
    {/if}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="scroll" bind:this={scroll} onkeydown={rows}>
      <div>
      <!-- One list, so that a row glides to its new group -->
      {#each entries as { key, part, state, count, s } (key)}
        <div class={["slot", s && part === 'quick' && state === 'idle' ? 'done' : state]} animate:flip={{ duration: reorder.settling ? 0 : motion(450) }} in:fade={{ duration: motion(250) }} out:leave={s} {@attach context(() => s && conversationMenu(s))} {@attach sortable(s && `${part}${s.pinned ? ' pinned' : ''}`, key, arrange)} {@attach drawer ? undefined : swipeAway(() => s)}>
          {#if s}
            {#if s.id === current && !drawer}<span class="picked"></span>{/if}
            {#if s.id === current && drawer}<span class="picked" in:receive={{ key: 'picked' }} out:send={{ key: 'picked' }}></span>{/if}
            <a href="#/s/{encodeURIComponent(s.id)}" class={["row", { stale: sessions.stale(s) }]} {@attach movable(() => s!, false)} {@attach takesFiles(() => s!.id)} aria-current={s.id === current ? 'page' : undefined} title="{s.label ?? s.agent} in {shortPath(s.cwd)}, {s.tmuxSessionName || s.tmuxSession}:{s.windowIndex}">
              <AgentMark agent={s.agent} color={s.color} state={part === 'quick' ? state : undefined} />
              <span class="title">{s.title || s.windowName}</span>
              <span class="when">{#if s.pinned}<Pin aria-label="Pinned" />{/if}{#if s.host}<b><HostIcon host={s.host} small />{sessions.on(s.host)?.label}</b>{/if}<TaskCount session={s} /> {#if sessions.stale(s)}<span class="then" title="Its computer is away. This is from then"><CloudOff aria-hidden="true" />{clock(sessions.stale(s)!)}</span>{:else}{s.since ? ago(s.since, now) : ''}{/if}</span>
              {#if hops.moving(s)}
                <span class="snippet"><MoveBar {s} /></span>
              {:else if state === 'waiting' && s.dialog?.detail?.length}
                <span class="snippet">{s.dialog.title ?? s.dialog.question}{#if beside}<code>{s.dialog.detail.join('\n')}</code>{/if}</span>
              {:else if state !== 'idle' || part === 'quick'}
                <span class="snippet">{s.dialog?.question || s.lastSnippet || shortPath(s.cwd)}</span>
              {/if}
            </a>
            {#if beside && state === 'waiting' && (hops.moving(s)?.phase ?? 'waiting') === 'waiting' && !sessions.stale(s) && verdicts(s.dialog).length}
              <div class="verdicts">
                {#each verdicts(s.dialog) as v, i (v.action)}
                  <button class={{ primary: i === 0 }} disabled={asking.held(s)} aria-label="{v.label}: {s.title || s.windowName}" onclick={() => asking.answer(s, v)}>{#if v.label === 'Allow'}<Check />{:else if v.label === 'Deny'}<X />{/if}{v.label}</button>
                {/each}
              </div>
            {/if}
          {:else}
            <FoldHead open={!prefs.parts.includes(part)} {count} onclick={() => fold(part)}><PartIcon {part} />{partLabel[part]}</FoldHead>
          {/if}
        </div>
      {:else}
        <p class="none">{sessions.link === 'live' ? 'No agent is running in tmux.' : 'Connecting.'}</p>
      {/each}
      <Shelf {now} />
      {#if shells.length}
        <section>
          <FoldHead open={!prefs.parts.includes('terminals')} count={shells.length} onclick={() => fold('terminals')}><SquareTerminal />Terminals</FoldHead>
          {#each prefs.parts.includes('terminals') ? [] : shells as w (w.id)}
            <a class="row" {@attach context(() => terminalMenu(w))} {@attach sortable('terminals', w.id, (order) => windows.arrange(order))} href="#/t/{windowKey(w.id)}" aria-current={windowKey(w.id) === terminal ? 'page' : undefined}>
              {#if windowKey(w.id) === terminal && !drawer}<span class="picked"></span>{/if}
              {#if windowKey(w.id) === terminal && drawer}<span class="picked" in:receive={{ key: 'picked' }} out:send={{ key: 'picked' }}></span>{/if}
              <span class="glyph"><ProgramIcon of={w.command} /></span>
              <span class="title">{w.name}</span>
              <span class="when">{windowPlace(w.sessionName, w.index)}</span>
              <span class="snippet">{w.command}{#if sessions.several}{' on '}<HostIcon host={w.host} small />{sessions.on(w.host)?.label}{/if} in {shortPath(w.cwd)}</span>
            </a>
          {/each}
        </section>
      {/if}
      {#each away as { text, problems } (text)}
        {#if drawer && problems.length}
          <details><summary class="away"><Unplug />{text}</summary>{#each problems as problem, n (n)}<p>{problem}</p>{/each}</details>
        {:else}
          <p class="away" title={problems.join('\n')}><Unplug />{text}</p>
        {/if}
      {/each}
      </div>
      <!-- At the bottom, where the list leaves room -->
      <section class="limits" aria-label="Usage"><FoldHead open={!prefs.parts.includes('usage')} onclick={() => fold('usage')}><Gauge />Usage</FoldHead><div hidden={prefs.parts.includes('usage')}><Usage compact /></div></section>
    </div>
    <footer>
      <span title="The computer that serves this page"><HostIcon host={sessions.here} />{sessions.host || 'tmux-harness'}</span>
      <button class="plain icon" aria-label="Resume" title="Resume a conversation (Alt H)" onclick={onhistory}><History /></button>
      <button class="plain icon" aria-label="Bell" aria-pressed={prefs.bell} title={prefs.bell ? 'The bell is on' : 'The bell is off'} onclick={onbell}>
        {#if prefs.bell}<Bell />{:else}<BellOff />{/if}
      </button>
      <button class="plain icon" aria-label="Settings" title="Settings" onclick={() => app.start('settings')}><Settings /></button>
      {#if !drawer}<button class="plain icon" data-fold aria-label="Collapse the sidebar" title="Collapse the sidebar (Alt B)" onclick={() => setSlim(true, true)}><PanelLeftClose /></button>{/if}
    </footer>
  {/if}
</nav>

<style>
  /* What has no state of its own is not in that of the conversation behind it */
  nav { --state: var(--quiet); }
  nav { display: flex; flex-direction: column; min-height: 0; border-right: 1px solid var(--edge); background: var(--pane); overflow: hidden; }
  header { display: flex; align-items: center; gap: 0.5rem; padding: 0.6rem 0.6rem 0.4rem 0.8rem; }
  .home { display: grid; flex: none; border-radius: 10px; }
  .home img { width: 2rem; height: 2rem; transition: rotate 0.6s var(--spring); }
  .home:hover img { rotate: -8deg; }
  button[aria-pressed='true'] { color: var(--yellow); }
  .find { flex: 1; justify-content: flex-start; min-width: 0; padding-right: 0.5rem; background: var(--well); color: var(--quiet); }
  .find span { flex: 1; overflow: hidden; text-align: left; text-overflow: ellipsis; white-space: nowrap; }
  footer { display: flex; align-items: center; gap: 0.1rem; padding: 0.35rem 0.5rem 0.35rem 1.1rem; border-top: 1px solid var(--edge); }
  footer span { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--quiet); }
  footer span :global(svg) { width: 1rem; height: 1rem; margin-right: 0.45rem; vertical-align: -0.15em; }
  .lost { margin: 0 0.6rem 0.4rem; }
  .scroll { display: flex; flex: 1; flex-direction: column; min-height: 0; overflow: hidden auto; padding: 0 0.6rem 0.75rem; }
  .none { padding: 0.75rem; color: var(--quiet); }
  .glyph { display: grid; grid-row: 1 / 3; place-items: center; width: 2rem; height: 2rem; border-radius: 11px; background: var(--well); color: var(--link); }
  .away { display: flex; align-items: center; gap: 0.6rem; margin-top: 0.4rem; padding: 0.25rem 0.7rem; color: var(--quiet); font-size: 0.875rem; overflow-wrap: anywhere; }
  .away :global(svg) { flex: none; }
  .row {
    position: relative; display: grid; grid-template-columns: auto minmax(0, 1fr) auto; column-gap: 0.65rem; align-items: center; isolation: isolate;
    padding: 0.35rem 0.6rem; border-radius: 13px; color: inherit; line-height: 1.3; text-decoration: none; transition: background 0.15s, scale 0.25s var(--spring);
  }
  .row:active { scale: 0.98; }
  .row :global(.mark) { grid-row: 1 / 3; align-self: start; width: 2rem; height: 2rem; margin-top: 0.1rem; border-radius: 11px; }
  .stale { opacity: 0.6; }
  .then { display: inline-flex; align-items: center; gap: 0.3rem; }
  .row:hover { background: color-mix(in oklab, var(--quiet) 11%, transparent); }
  .picked { position: absolute; inset: 0; z-index: -1; border: 1px solid color-mix(in oklab, var(--link) 45%, transparent); border-radius: 13px; background: color-mix(in oklab, var(--link) 18%, transparent); view-transition-name: picked; }
  .title, .snippet { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .title { font-weight: 650; }
  .when, .snippet { color: var(--quiet); font-size: 0.875rem; }
  .when b { margin-right: 0.45rem; padding: 0.05rem 0.45rem; border-radius: 7px; background: color-mix(in oklab, var(--link) 16%, transparent); color: var(--text); font-weight: 600; }
  .snippet { grid-column: 2 / -1; }
  .slot.waiting .snippet { color: var(--text); white-space: pre-wrap; overflow-wrap: anywhere; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 10; line-clamp: 10; }
  .slot { position: relative; isolation: isolate; }
  /* Held by a finger or the mouse */
  .slot:global(.lifted), .row:global(.lifted) { z-index: 3; border-radius: 13px; background: var(--raised); box-shadow: var(--shadow); cursor: grabbing; }
  .slot:global(.parting) { z-index: 4; border-radius: 13px; background: var(--raised); box-shadow: var(--shadow); }
  .slot, .row, .primary { -webkit-touch-callout: none; user-select: none; }
  /* Swiped: what it does comes in from the side it leaves free */
  .slot:has(> .row) { touch-action: pan-y; }
  .slot:global(.going)::before, .slot:global(.going)::after {
    content: 'Close'; position: absolute; inset-block: 1px; width: 100vw; padding-inline: 1.25rem; border-radius: 13px; display: flex; align-items: center;
    background: color-mix(in oklab, var(--failed) 22%, transparent); color: var(--failed); font-weight: 650; transition: background 0.15s, color 0.15s;
  }
  .slot:global(.going)::before { right: calc(100% + 0.4rem); justify-content: flex-end; }
  .slot:global(.going)::after { left: calc(100% + 0.4rem); }
  .slot:global(.closed)::after { content: 'Closed'; }
  .slot:global(.sure)::before, .slot:global(.sure)::after { background: var(--failed); color: var(--solid); }
  .slot.waiting .row { padding-bottom: 0.2rem; }
  .slot.waiting code { display: block; margin-top: 0.15rem; padding: 0.2rem 0.55rem; border-radius: 9px; background: var(--well); }
  .verdicts { display: flex; gap: 0.5rem; padding: 0 0.6rem 0.25rem 3.25rem; }
  .verdicts button { min-height: 2rem; padding-block: 0.2rem; }
  .slot.idle .row { padding-block: 0.3rem; }
  .slot.idle .row :global(.mark) { grid-row: 1; width: 1.5rem; height: 1.5rem; margin: 0 0.25rem; border-radius: 8px; }
  .slot.idle .row :global(.mark svg) { width: 0.95rem; height: 0.95rem; }
  .title { transition: color 0.3s; }
  .slot.idle .title { color: var(--quiet); font-weight: 400; }
  .slot.idle .row[aria-current] .title { color: var(--text); }
  /* There is room: between the groups most, then between the rows, then in them */
  nav {
    --fold-inset: 0.75rem; --fold-gap: 0.8rem;
    .slot:first-child { --fold-gap: 0; }
    header { gap: 0.65rem; padding: 0.9rem 0.9rem 0.7rem 1.1rem; }
    .scroll { padding: 0 0.75rem 1.25rem; }
    .lost { margin-inline: 0.9rem; }
    .row { row-gap: 0.15rem; column-gap: 0.85rem; margin-bottom: 0.2rem; padding: 0.6rem 0.75rem; }
    .row :global(.mark), .glyph { width: 2.25rem; height: 2.25rem; }
    .slot.waiting .row { padding-bottom: 0.35rem; }
    .verdicts { padding: 0.15rem 0.75rem 0.6rem 3.85rem; }
    .slot.idle .row { padding-block: 0.45rem; }
    .slot.idle .row :global(.mark) { width: 1.6rem; height: 1.6rem; margin-inline: 0.325rem; }
    .away { padding-inline: 0.85rem; }
    footer { padding: 0.55rem 0.75rem 0.55rem 1.35rem; }
  }
  /* Over the page: the dialog has the frame, and the system's bars are its own to mind */
  nav.drawer { height: 100%; border: 0; background: none; }
  nav.drawer header { padding-top: calc(0.9rem + env(safe-area-inset-top)); }
  nav.drawer footer { padding-bottom: calc(0.55rem + env(safe-area-inset-bottom)); }
  /* One that leaves may have it still, and there is only one of a name */
  .drawer .picked, .slot:global([inert]) .picked { view-transition-name: none; }
  .scroll > * { flex: none; }
  .limits { margin-top: auto; }
  .limits > div { margin-top: 0.2rem; }
  .limits:not(:has(details, article)) { display: none; }
  summary { min-height: 2.5rem; margin: 0; list-style: none; cursor: pointer; }
  summary::-webkit-details-marker { display: none; }
  details p { padding: 0 0.7rem 0.3rem; color: var(--quiet); font-size: 0.875rem; overflow-wrap: anywhere; }
  @media (pointer: coarse) {
    .drawer .icon { width: 2.75rem; height: 2.75rem; }
    .drawer .find { min-height: 2.75rem; }
    .drawer .home { margin: -0.4rem; padding: 0.4rem; }
    .verdicts { gap: 14px; }
    .verdicts button { min-width: 88px; min-height: 44px; }
    .slot.idle .row { min-height: 42px; }
  }
</style>
