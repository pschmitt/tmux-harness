<script lang="ts">
  import { Bell, BellOff, History, PanelLeftOpen, Plus, Search, Settings, Unplug } from '@lucide/svelte'
  import { flip } from 'svelte/animate'
  import AgentMark from './AgentMark.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import StateIcon from './StateIcon.svelte'
  import { takesFiles } from './lib/filedrop'
  import { windowKey } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { app, conversationMenu, terminalMenu } from './lib/menus'
  import { movable } from './lib/move.svelte'
  import { motion, prefs, setSlim } from './lib/prefs.svelte'
  import { grouped, sessions, stateLabel } from './lib/sessions.svelte'
  import type { Session, TmuxWindow } from './lib/types'

  /** The list, folded: who is there and who needs the user. */
  let { current, terminal, shells, onnew, onpalette, onhistory, onbell }: {
    current: string
    terminal: string
    shells: TmuxWindow[]
    onnew: () => void
    onpalette: () => void
    onhistory: () => void
    onbell: () => void
  } = $props()

  let all = $derived(grouped(sessions.all).flatMap((g) => g.sessions))
  let away = $derived(sessions.hosts.filter((h) => h.name && h.link !== 'live'))
  const says = (s: Session) => `${s.title || s.windowName}, ${stateLabel[s.state ?? 'idle'].toLowerCase()}${s.host ? `, on ${sessions.on(s.host)?.label}` : ''}`
  function rows(event: KeyboardEvent) {
    const by = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    if (!by || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    const list = [...(event.currentTarget as HTMLElement).querySelectorAll<HTMLElement>('a.mini')]
    const at = list.indexOf(event.target as HTMLElement)
    if (at < 0) return
    event.preventDefault()
    list[at + by]?.focus()
  }
</script>

<div class="top">
  <a href="#/" aria-label="Overview" title="Overview"><img src="/logo.svg" alt="" width="36" height="36" /></a>
  <button class="primary icon" aria-label="New" title="New conversation" onclick={onnew}><Plus /></button>
  <button class="plain icon" aria-label="Go to or do" title="Go to or do" onclick={onpalette}><Search /></button>
</div>
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="scroll" onkeydown={rows}>
  {#each all as s (s.id)}
    <a href="#/s/{encodeURIComponent(s.id)}" class={["mini", s.state]} animate:flip={{ duration: motion(450) }} {@attach context(() => conversationMenu(s))} {@attach movable(() => s, false)} {@attach takesFiles(() => s.id)}
      aria-current={s.id === current ? 'page' : undefined} aria-label={says(s)} title={says(s)}>
      <AgentMark agent={s.agent} color={s.color} />
      {#if s.state && s.state !== 'idle'}<span class="badge"><StateIcon state={s.state} label="" /></span>{/if}
    </a>
  {/each}
  {#if shells.length && all.length}<hr />{/if}
  {#each shells as w (w.id)}
    <a href="#/t/{windowKey(w.id)}" class="mini" {@attach context(() => terminalMenu(w))} aria-current={windowKey(w.id) === terminal ? 'page' : undefined} aria-label="{w.name}, {w.sessionName}:{w.index}" title="{w.name}, {w.sessionName}:{w.index}">
      <span class="glyph"><ProgramIcon of={w.command} /></span>
    </a>
  {/each}
  {#each away as h (h.name)}
    <span class="away" role="img" aria-label="{h.label} is not connected" title={h.problem ?? `${h.label} is not connected`}><Unplug /></span>
  {/each}
</div>
{#if sessions.link === 'lost'}<span class="away lost" role="status" title="Connection lost. Trying again. If it stays away, reload to sign in."><Unplug /><span>Connection lost</span></span>{/if}
<div class="bottom">
  <button class="plain icon spare" aria-label="Resume" title="Resume a conversation (Alt H)" onclick={onhistory}><History /></button>
  <button class="plain icon spare" aria-label="Bell" aria-pressed={prefs.bell} title={prefs.bell ? 'The bell is on' : 'The bell is off'} onclick={onbell}>
    {#if prefs.bell}<Bell />{:else}<BellOff />{/if}
  </button>
  <button class="plain icon" aria-label="Settings" title="Settings" onclick={() => app.start('settings')}><Settings /></button>
  <button class="plain icon" data-fold aria-label="Expand the sidebar" title="Expand the sidebar (Alt B)" onclick={() => setSlim(false, true)}><PanelLeftOpen /></button>
</div>

<style>
  .top, .scroll, .bottom { display: flex; flex-direction: column; align-items: center; gap: 0.15rem; }
  .top { padding: 0.6rem 0 0.4rem; }
  .bottom { padding: 0.35rem 0; border-top: 1px solid var(--edge); }
  .top a { display: grid; margin-bottom: 0.25rem; border-radius: 10px; }
  .scroll { flex: 1; min-height: 0; overflow-y: auto; padding: 0.2rem 0 1rem; scrollbar-width: none; }
  .mini { position: relative; display: grid; flex: none; place-items: center; width: 2.5rem; height: 2.5rem; border: 1px solid transparent; border-radius: 12px; color: inherit; transition: background 0.15s; }
  .mini:hover { background: color-mix(in oklab, var(--quiet) 14%, transparent); }
  .mini[aria-current] { border-color: color-mix(in oklab, var(--link) 45%, transparent); background: color-mix(in oklab, var(--link) 24%, transparent); }
  .badge { position: absolute; right: -0.1rem; bottom: -0.1rem; display: grid; place-items: center; width: 1.1rem; height: 1.1rem; border-radius: 50%; background: var(--page); }
  .mini :global(.mark) { width: 2rem; height: 2rem; border-radius: 10px; }
  .badge :global(svg) { width: 0.85rem; height: 0.85rem; }
  .glyph { display: grid; place-items: center; width: 2rem; height: 2rem; border-radius: 10px; background: var(--well); color: var(--link); }
  hr { width: 1.8rem; margin: 0.2rem 0; border: 0; border-top: 1px solid var(--edge); }
  .away { display: grid; place-items: center; padding: 0.5rem; color: var(--quiet); }
  .lost { color: var(--failed); }
  /* A low window needs the room for the conversations */
  @media (max-height: 32rem) { .spare { display: none; } }
  .lost span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
</style>
