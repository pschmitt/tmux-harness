<script lang="ts">
  import { Bell, BellOff, History, PanelLeftOpen, Plus, Search, Settings, Unplug } from '@lucide/svelte'
  import { flip } from 'svelte/animate'
  import { scale } from 'svelte/transition'
  import AgentMark from './AgentMark.svelte'
  import MoveBar from './MoveBar.svelte'
  import { hops } from './lib/hop.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import { takesFiles } from './lib/filedrop'
  import { awayRows, windowKey } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { app, conversationMenu, terminalMenu } from './lib/menus'
  import { movable } from './lib/move.svelte'
  import { leave } from './lib/leave'
  import { longPress } from './lib/longpress'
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
  let away = $derived(awayRows(sessions.away))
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
  <button class="primary icon" aria-label="New" title="New conversation or terminal. Hold it for a terminal at once" onclick={onnew} {@attach longPress(() => app.newTerminal())}><Plus /></button>
  <button class="plain icon" aria-label="Search" title="Search" onclick={onpalette}><Search /></button>
</div>
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="scroll" onkeydown={rows}>
  {#each all as s (s.id)}
    <a href="#/s/{encodeURIComponent(s.id)}" class={["mini", s.state]} animate:flip={{ duration: motion(450) }} in:scale={{ duration: motion(250), start: 0.6 }} out:leave={s} {@attach context(() => conversationMenu(s))} {@attach movable(() => s, false)} {@attach takesFiles(() => s.id)}
      aria-current={s.id === current ? 'page' : undefined} aria-label={says(s)} title={says(s)}>
      {#if s.id === current}<span class="picked"></span>{/if}
      <AgentMark agent={s.agent} color={s.color} state={s.state} />
      {#if hops.moving(s)}<MoveBar {s} bare />{/if}
    </a>
  {/each}
  {#if shells.length && all.length}<hr />{/if}
  {#each shells as w (w.id)}
    <a href="#/t/{windowKey(w.id)}" class="mini" {@attach context(() => terminalMenu(w))} aria-current={windowKey(w.id) === terminal ? 'page' : undefined} aria-label="{w.name}, {w.sessionName}:{w.index}" title="{w.name}, {w.sessionName}:{w.index}">
      {#if windowKey(w.id) === terminal}<span class="picked"></span>{/if}
      <span class="glyph"><ProgramIcon of={w.command} /></span>
    </a>
  {/each}
  {#each away as { text, problems } (text)}
    <span class="away" role="img" aria-label={text} title={[text, ...problems].join('\n')}><Unplug /></span>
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
  .mini { position: relative; display: grid; flex: none; place-items: center; width: 2.5rem; height: 2.5rem; border-radius: 12px; color: inherit; isolation: isolate; transition: background 0.15s, scale 0.25s var(--spring); }
  .mini:active { scale: 0.93; }
  .mini:global(.parting) { z-index: 2; }
  .mini:hover { background: color-mix(in oklab, var(--quiet) 14%, transparent); }
  /* It glides to the next one, as in the list (app.css) */
  .picked { position: absolute; inset: 0; z-index: -1; border: 1px solid color-mix(in oklab, var(--link) 45%, transparent); border-radius: 12px; background: color-mix(in oklab, var(--link) 24%, transparent); view-transition-name: picked; }
  .mini:global([inert]) .picked { view-transition-name: none; }
  .mini :global(.mark) { --behind: var(--page); width: 2rem; height: 2rem; border-radius: 10px; }
  .glyph { display: grid; place-items: center; width: 2rem; height: 2rem; border-radius: 10px; background: var(--well); color: var(--link); }
  hr { width: 1.8rem; margin: 0.2rem 0; border: 0; border-top: 1px solid var(--edge); }
  .away { display: grid; place-items: center; padding: 0.5rem; color: var(--quiet); }
  .lost { color: var(--failed); }
  /* A low window needs the room for the conversations */
  @media (max-height: 32rem) { .spare { display: none; } }
  .lost span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
</style>
