<!-- The start page: what needs the user, then what runs. On a phone it is the list as well. -->
<script lang="ts">
  import { ChevronRight, History, Plus, Search, Server, Settings, SquareTerminal, Unplug } from '@lucide/svelte'
  import { flip } from 'svelte/animate'
  import { fade } from 'svelte/transition'
  import AgentMark from './AgentMark.svelte'
  import Ask from './Ask.svelte'
  import HomeRow from './HomeRow.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Queued from './Queued.svelte'
  import StartBox from './StartBox.svelte'
  import StateIcon from './StateIcon.svelte'
  import Usage from './Usage.svelte'
  import { says } from './lib/board'
  import { Asking } from './lib/asking.svelte'
  import { windowKey, windowPlace } from './lib/hosts'
  import { phone } from './lib/layout'
  import { offline } from './lib/offline.svelte'
  import { context } from './lib/menu.svelte'
  import { app, conversationMenu, hostMenu, pageMenu, terminalMenu } from './lib/menus'
  import { motion } from './lib/prefs.svelte'
  import { seen } from './lib/seen.svelte'
  import { grouped, sessions, stateLabel, type Host } from './lib/sessions.svelte'
  import { ago, shortPath } from './lib/timeline'
  import type { Session, State } from './lib/types'
  import { windows } from './lib/windows.svelte'

  let { onopen, onnew, onterminal, onhistory, onpalette }: {
    onopen: (id: string) => void
    onnew: (host?: string, agent?: string) => void
    onterminal: () => void
    onhistory: () => void
    onpalette: () => void
  } = $props()

  const asking = new Asking()
  let groups = $derived(grouped(sessions.all))
  const of = (state: State) => groups.find((g) => g.state === state)?.sessions ?? []
  let waiting = $derived(of('waiting'))
  let failed = $derived(of('error'))
  let working = $derived(of('working'))
  let done = $derived(of('done'))
  let idle = $derived(of('idle'))
  let shells = $derived(windows.plain(sessions.all))
  let away = $derived(sessions.hosts.filter((h) => h.name && h.link !== 'live'))
  /** What there is to do or to watch. */
  let quiet = $derived(!waiting.length && !failed.length && !working.length)
  let news = $derived(done.filter((s) => seen.isNew(s)))
  /** All those not read yet, then a few others: fewer while there is something else to look at. */
  let answers = $derived([...news, ...done.filter((s) => !news.includes(s))].slice(0, Math.max(news.length, quiet ? 6 : 4)))
  let empty = $derived(sessions.link !== 'live' && !sessions.all.length ? 'Connecting to tmux.' : !sessions.all.length ? 'No agent is running in tmux.' : quiet ? 'All quiet. Nothing needs you.' : '')
  /** The box is there once it is known whether there is a connection; without one, what it starts waits. */
  let live = $state(false)
  $effect(() => { if (sessions.link !== 'connecting') live = true })

  let now = $state(Date.now())
  /** Something counts seconds. */
  let counting = $derived(working.some((s) => s.step?.startedAt))
  $effect(() => {
    const tick = () => { if (!document.hidden) now = Date.now() }
    tick()
    const timer = setInterval(tick, counting ? 1000 : 30_000)
    document.addEventListener('visibilitychange', tick)
    return () => { clearInterval(timer); document.removeEventListener('visibilitychange', tick) }
  })

  let scroll = $state<HTMLElement>()
  /** The height of what floats over the list. */
  let top = $state(60)
  let terminals = $state<HTMLElement>()
  const toGroup = (state: State) => scroll?.querySelector(`[data-group="${state}"]`)?.scrollIntoView({ block: 'start', behavior: motion(1) ? 'smooth' : 'auto' })
  /** To the terminals; with none to jump to, a new one. */
  const toTerminals = () => (terminals ? terminals.scrollIntoView({ block: 'start', behavior: motion(1) ? 'smooth' : 'auto' }) : onterminal())
  const counted: Partial<Record<State, (n: number) => string>> = { waiting: (n) => `${n} ${n === 1 ? 'needs' : 'need'} you`, error: (n) => `${n} failed`, working: (n) => `${n} working`, done: (n) => `${n} done` }
  function runs(h: Host) {
    if (h.name && h.link !== 'live') return h.link === 'connecting' ? 'Connecting' : 'No answer'
    const n = sessions.all.filter((s) => s.host === h.name).length
    return n ? `${n} open` : 'Nothing runs'
  }

  /** Notices stand above the box, not on it. */
  function below(dock: HTMLElement) {
    const root = document.documentElement
    const watch = new ResizeObserver(() => root.style.setProperty('--below', `${dock.offsetHeight + 8}px`))
    watch.observe(dock)
    return () => {
      watch.disconnect()
      root.style.removeProperty('--below')
    }
  }
</script>

{#snippet rows(list: Session[])}
  {#each list as s (s.id)}<div class="item" animate:flip={{ duration: motion(350) }} in:fade={{ duration: motion(250) }}><HomeRow {s} {now} touch={!phone.current} /></div>{/each}
{/snippet}
{#snippet group(state: State, list: Session[], title = stateLabel[state])}
  {#if list.length}
    <section data-group={state} class={state} aria-label={title}>
      <h2>{title}</h2>
      {@render rows(list)}
    </section>
  {/if}
{/snippet}
{#snippet asks()}
  {#if waiting.length}
    <section data-group="waiting" class="waiting" aria-label={stateLabel.waiting}>
      {#if !phone.current}<h2>{stateLabel.waiting}</h2>{/if}
      <div class="asks">
        {#each waiting as s (s.id)}<div animate:flip={{ duration: motion(350) }} in:fade={{ duration: motion(250) }}><Ask {s} {asking} {now} touch={!phone.current} /></div>{/each}
      </div>
    </section>
  {/if}
{/snippet}

{#if phone.current}
  <nav class="phone" aria-label="Conversations" {@attach context(pageMenu)}>
    <div class="top" bind:clientHeight={top}>
    <header>
      <div class="chips" role="status">
        {#each groups.filter((g) => counted[g.state]) as g (g.state)}
          {const count = $derived(counted[g.state]!(g.sessions.length))}
          <button class={g.state} aria-label={count} title={count} onclick={() => toGroup(g.state)}><StateIcon state={g.state} label="" />{g.sessions.length}</button>
        {:else}
          <strong>{sessions.all.length ? 'All quiet' : sessions.link === 'live' ? 'No agents' : 'Connecting'}</strong>
        {/each}
      </div>
      <button class="plain icon" aria-label="Settings" title="Settings" onclick={() => app.start('settings')}><Settings /></button>
    </header>
    {#if sessions.link === 'lost'}<p class="lost" role="status">{offline.says}</p>{/if}
    </div>
    <div class="scroll" bind:this={scroll} style:--top="{top}px">
      <Queued onedit={onnew} />
      {@render asks()}
      {@render group('error', failed)}
      {@render group('working', working)}
      {@render group('done', done)}
      {#if !sessions.all.length}<p class="none">{empty}</p>{/if}
      {#if idle.length}
        {const pinned = $derived(idle.filter((s) => s.pinned))}
        {const rest = $derived(idle.filter((s) => !s.pinned))}
        {@render group('idle', pinned, 'Pinned')}
        {#if rest.length}
          <details class="fold" open={quiet && !done.length}>
            <summary><span>{rest.length} idle</span><ChevronRight /></summary>
            {@render rows(rest)}
          </details>
        {/if}
      {/if}
      {#if windows.all.length}
        <section bind:this={terminals} aria-label="Terminals">
          <h2>Terminals<button class="plain icon" aria-label="New terminal" title="New terminal" onclick={onterminal}><Plus /></button></h2>
          {#each shells as w (w.id)}
            <a class="shell" href="#/t/{windowKey(w.id)}" {@attach context(() => terminalMenu(w))}>
              <span class="glyph"><ProgramIcon of={w.command} /></span>
              <b>{w.name}</b><span>{windowPlace(w.sessionName, w.index)}</span>
              <small>{w.command}{sessions.several ? ` on ${sessions.on(w.host)?.label}` : ''} in {shortPath(w.cwd)}</small>
            </a>
          {/each}
        </section>
      {/if}
      <div class="limits"><Usage compact /></div>
      {#if away.length}
        <!-- One line at the end, as computers that sleep are nothing to act on -->
        <details class="asleep">
          <summary><Unplug /><span>Not connected: {away.map((h) => h.label).join(', ')}</span></summary>
          {#each away as h (h.name)}<p>{h.link === 'connecting' ? `Connecting to ${h.label}` : (h.problem ?? `Lost ${h.label}. Trying again.`)}</p>{/each}
        </details>
      {/if}
    </div>
    <div class="bar" role="toolbar" aria-label="Actions">
      <button class="primary" onclick={() => onnew()}><Plus />New conversation</button>
      <button class="plain" aria-label="Search" title="Go to or do" onclick={onpalette}><Search /></button>
      <button class="plain" aria-label="Terminals" title="Terminals" onclick={toTerminals}><SquareTerminal /></button>
      <button class="plain" aria-label="Resume" title="Resume a conversation" onclick={onhistory}><History /></button>
    </div>
  </nav>
{:else}
  <div class="page" {@attach context(pageMenu)}>
    <div class="scroll">
      <div class={{ column: true, quiet }}>
        <Queued onedit={onnew} />
        {#if empty}<p class="none">{empty}</p>{/if}
        {@render asks()}
        {@render group('error', failed)}
        {@render group('working', working)}
        {#if answers.length}
          <section class="done" aria-label="Latest answers">
            <h2>Latest answers</h2>
            <div class="answers">
              {#each answers as s (s.id)}
                <a class="answer" href="#/s/{encodeURIComponent(s.id)}" animate:flip={{ duration: motion(350) }} in:fade={{ duration: motion(250) }} {@attach context(() => conversationMenu(s))}>
                  <AgentMark agent={s.agent} color={s.color} />
                  <b>{s.title || s.windowName}</b>
                  <span>{#if seen.isNew(s)}<i role="img" aria-label="New" title="New since you looked"></i>{/if}{#if s.since}<time>{ago(s.since, now / 1000)}</time>{/if}</span>
                  <p>{says(s).text || 'Nothing said'}</p>
                </a>
              {/each}
            </div>
          </section>
        {/if}
        <section class="usage" aria-label="Limits"><h2>Limits</h2><Usage strip /></section>
        {#if sessions.several}
          <section aria-label="Computers">
            <h2>Computers</h2>
            <div class="hosts">
              {#each sessions.hosts as h (h.name)}
                {const off = $derived(!!h.name && h.link !== 'live')}
                <div class={{ host: true, off }} title={h.problem} {@attach context(() => hostMenu(h.name))}>
                  <Server /><b>{h.label || 'This computer'}</b><span>{runs(h)}</span>
                  <button class="plain icon" disabled={off} aria-label="Start a conversation on {h.label}" title="Start a conversation on {h.label}" onclick={() => onnew(h.name)}><Plus /></button>
                </div>
              {/each}
            </div>
          </section>
        {/if}
      </div>
    </div>
    {#if live}<div class="dock" {@attach below}><StartBox {onopen} /></div>{/if}
  </div>
{/if}

<style>
  .scroll { overflow: hidden auto; }
  section { margin-top: 1.6rem; scroll-margin-top: 0.25rem; }
  h2 { display: flex; align-items: center; justify-content: space-between; margin-bottom: 0.35rem; color: var(--quiet); font-size: 0.93rem; font-weight: 650; letter-spacing: 0; }
  /* In the colour of what it lists */
  :is(.waiting, .error, .working, .done) > h2 { color: var(--state); }
  .item + .item { border-top: 1px solid var(--edge); }
  .asks { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(21rem, 100%), 1fr)); gap: 0.8rem; align-items: start; }
  .none { padding: 1.5rem 0.2rem; color: var(--quiet); }

  .page { display: flex; flex-direction: column; height: 100%; container-type: inline-size; }
  .page > .scroll { flex: 1; min-height: 0; mask: linear-gradient(#000 calc(100% - 1rem), transparent); }
  /* Where a conversation has its message box */
  .dock { flex: none; width: 100%; max-width: 60rem; margin: 0 auto; padding: 0.25rem clamp(1rem, 3cqi, 2rem) 1rem; }
  .column { max-width: 60rem; margin: 0 auto; padding: clamp(1rem, 2.5cqi, 1.75rem) clamp(1rem, 3cqi, 2rem) 2rem; }
  /* With little to show it does not hang from the top */
  .column.quiet { padding-top: clamp(1rem, 9vh, 6rem); }
  .column .none { padding-block: 1rem 0; }
  .answers { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(24rem, 100%), 1fr)); gap: 0.7rem; }
  .answer { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 0.4rem 0.65rem; align-items: center; align-content: start; min-width: 0; padding: 0.75rem 0.9rem; border: 1px solid var(--edge); border-radius: 16px; background: var(--solid); color: inherit; line-height: 1.4; text-decoration: none; transition: border-color 0.15s; }
  .answer:hover { border-color: color-mix(in oklab, var(--link) 60%, transparent); }
  .answer b { overflow: hidden; font-weight: 650; text-overflow: ellipsis; white-space: nowrap; }
  .answer span { display: flex; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.875rem; }
  .answer i { width: 0.55rem; height: 0.55rem; border-radius: 50%; background: var(--state); }
  .answer p { display: -webkit-box; grid-column: 1 / -1; overflow: hidden; color: var(--quiet); font-size: 0.93rem; overflow-wrap: anywhere; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; }
  /* Without an account that has limits there is nothing below the heading */
  .usage:not(:has(article)) { display: none; }
  .hosts { display: flex; flex-wrap: wrap; gap: 0.5rem; }
  .host { display: flex; align-items: center; gap: 0.5rem; min-width: 0; padding-left: 0.8rem; border: 1px solid var(--edge); border-radius: 999px; }
  .host b { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 400; }
  .host span { color: var(--quiet); font-size: 0.875rem; }
  .host.off { color: var(--quiet); }

  .phone { position: relative; display: flex; flex-direction: column; min-height: 0; overflow: hidden; background: var(--page); }
  header { display: flex; align-items: center; gap: 0.5rem; min-height: 3.75rem; padding: 0.4rem 0.6rem 0.4rem 0.9rem; }
  /* The list goes on behind it, up to the edge of the screen */
  .top { position: absolute; inset: 0 0 auto; z-index: 1; padding-top: env(safe-area-inset-top); pointer-events: none; }
  .top :is(button, .lost, strong) { pointer-events: auto; backdrop-filter: blur(14px); }
  header > button { border-radius: 50%; background: color-mix(in srgb, var(--page) 60%, transparent); }
  .chips { display: flex; flex: 1; gap: 0.45rem; min-width: 0; }
  .chips button { min-height: 2.75rem; padding: 0 0.85rem; border-color: transparent; border-radius: 999px; background: color-mix(in srgb, color-mix(in oklab, var(--state) 14%, var(--page)) 78%, transparent); color: var(--state); font-size: 1.05rem; font-weight: 700; font-variant-numeric: tabular-nums; }
  .chips :is(.waiting, .error) { background: color-mix(in srgb, color-mix(in oklab, var(--state) 28%, var(--page)) 84%, transparent); }
  .chips strong { padding: 0.35rem 0.9rem; margin-left: -0.5rem; border-radius: 999px; background: color-mix(in srgb, var(--page) 60%, transparent); font-size: 1.3rem; letter-spacing: -0.01em; }
  .lost { margin: 0 0.9rem 0.5rem; padding: 0.5rem 0.8rem; border-radius: 12px; background: color-mix(in srgb, color-mix(in oklab, var(--failed) 22%, var(--page)) 88%, transparent); font-size: 0.9rem; }
  .phone .scroll { flex: 1; min-height: 0; padding: calc(var(--top) + 0.25rem) 0.9rem 1rem; mask: linear-gradient(transparent, #000 calc(var(--top) + 0.25rem)); }
  .phone section { margin-top: 1.1rem; scroll-margin-top: calc(var(--top) + 0.25rem); }
  .phone .scroll > :global(section:first-child) { margin-top: 0; }
  .fold { margin-top: 0.8rem; }
  summary { display: flex; align-items: center; gap: 0.6rem; min-height: 2.75rem; color: var(--quiet); list-style: none; cursor: pointer; }
  summary::-webkit-details-marker { display: none; }
  summary span { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fold summary { font-size: 0.93rem; font-weight: 650; }
  .fold summary > :global(svg) { transition: rotate 0.2s; }
  .fold[open] summary > :global(svg) { rotate: 90deg; }
  .fold .item + .item { border: 0; }
  .shell { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; column-gap: 0.75rem; align-items: center; padding: 0.45rem 0; color: inherit; line-height: 1.35; text-decoration: none; }
  .shell b, .shell small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .shell span, .shell small { color: var(--quiet); font-size: 0.875rem; }
  .shell small { grid-column: 2 / -1; }
  .shell .glyph { display: grid; grid-row: 1 / 3; place-items: center; width: 2.25rem; height: 2.25rem; border-radius: 12px; background: var(--well); color: var(--link); font-size: 1rem; }
  .limits { padding-top: 1rem; }
  .asleep { margin-top: 0.4rem; color: var(--quiet); font-size: 0.875rem; }
  .asleep p { padding: 0.15rem 0; overflow-wrap: anywhere; }
  .bar { display: flex; flex: none; align-items: center; gap: 0.25rem; padding: 0.5rem 0.6rem calc(0.5rem + env(safe-area-inset-bottom)) 0.75rem; border-top: 1px solid var(--edge); }
  .bar button { width: 3rem; min-height: 3rem; padding: 0; font-size: 1.15rem; }
  .bar .primary { flex: 1; width: auto; min-width: 0; border-radius: 999px; font-size: 1rem; white-space: nowrap; }
</style>
