<script lang="ts">
  import { PanelLeftOpen, Plus, Search, Unplug } from '@lucide/svelte'
  import { flip } from 'svelte/animate'
  import AgentMark from './AgentMark.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import StateIcon from './StateIcon.svelte'
  import { takesFiles } from './lib/filedrop'
  import { windowKey } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { conversationMenu, terminalMenu } from './lib/menus'
  import { movable } from './lib/move.svelte'
  import { motion, setSlim } from './lib/prefs.svelte'
  import { grouped, sessions, stateLabel } from './lib/sessions.svelte'
  import type { Session, TmuxWindow } from './lib/types'

  /** The list, folded: who is there and who needs the user. */
  let { current, terminal, shells, onnew, onpalette }: {
    current: string
    terminal: string
    shells: TmuxWindow[]
    onnew: () => void
    onpalette: () => void
  } = $props()

  let all = $derived(grouped(sessions.all).flatMap((g) => g.sessions))
  let away = $derived(sessions.hosts.filter((h) => h.name && h.link !== 'live'))
  const says = (s: Session) => `${s.title || s.windowName}, ${stateLabel[s.state ?? 'idle'].toLowerCase()}${s.host ? `, on ${sessions.on(s.host)?.label}` : ''}`
</script>

<div class="top">
  <a href="#/" aria-label="Overview" title="Overview"><img src="/logo.svg" alt="" width="36" height="36" /></a>
  <button class="plain icon" data-fold aria-label="Expand the sidebar" title="Expand the sidebar (Alt B)" onclick={() => setSlim(false, true)}><PanelLeftOpen /></button>
  <button class="primary icon" aria-label="New" title="New conversation" onclick={onnew}><Plus /></button>
  <button class="plain icon" aria-label="Go to or do" title="Go to or do" onclick={onpalette}><Search /></button>
</div>
<div class="scroll">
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

<style>
  .top, .scroll { display: flex; flex-direction: column; align-items: center; gap: 0.4rem; }
  .top { padding: 0.9rem 0 0.6rem; }
  .top a { display: grid; margin-bottom: 0.3rem; border-radius: 10px; }
  .scroll { flex: 1; min-height: 0; overflow-y: auto; padding: 0.2rem 0 1rem; scrollbar-width: none; }
  .mini { position: relative; display: grid; flex: none; place-items: center; width: 3.1rem; height: 3.1rem; border: 1px solid transparent; border-radius: 16px; color: inherit; transition: background 0.15s; }
  .mini:hover { background: color-mix(in oklab, var(--quiet) 14%, transparent); }
  .mini[aria-current] { border-color: color-mix(in oklab, var(--link) 45%, transparent); background: color-mix(in oklab, var(--link) 24%, transparent); }
  .badge { position: absolute; right: -0.1rem; bottom: -0.1rem; display: grid; place-items: center; width: 1.3rem; height: 1.3rem; border-radius: 50%; background: var(--side); }
  .badge :global(svg) { width: 1rem; height: 1rem; }
  .glyph { display: grid; place-items: center; width: 2.4rem; height: 2.4rem; border-radius: 13px; background: var(--well); color: var(--link); }
  hr { width: 1.8rem; margin: 0.2rem 0; border: 0; border-top: 1px solid var(--edge); }
  .away { display: grid; place-items: center; padding: 0.5rem; color: var(--quiet); }
  .lost { color: var(--failed); }
  .lost span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
</style>
