<script lang="ts">
  import { AArrowDown, AArrowUp, ArrowDown, ArrowDownToLine, ArrowLeft, ArrowRight, ArrowUp, ChevronLeft, ClipboardPaste, EllipsisVertical, Folder, Keyboard, Scaling, Server, X } from '@lucide/svelte'
  import { onMount, untrack } from 'svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import ViewSwitch from './ViewSwitch.svelte'
  import { at, hostOf, windowId, windowKey } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { copyText } from './lib/copy'
  import type { Key } from './lib/keys'
  import { toast } from './lib/toasts.svelte'
  import { selectionMenu } from './lib/menus'
  import { pause } from './lib/api'
  import { ownFont } from './lib/font'
  import type { Link, View, WindowTerminal } from './lib/terminal'
  import { sessions } from './lib/sessions.svelte'
  import { shortPath } from './lib/timeline'
  import { prefs } from './lib/prefs.svelte'
  import { windows } from './lib/windows.svelte'

  let { window: key, onturned, onswitch, onpalette }: { window: string; onturned: (key: string) => void; onswitch: () => void; onpalette: () => void } = $props()

  let shown = $derived(windows.find(key))
  let talk = $derived(sessions.all.find((s) => s.windowId === windowId(key)))
  let name = $derived(shown?.name ?? talk?.windowName ?? 'Terminal')

  let box: HTMLElement
  let terminal: WindowTerminal | undefined
  let link = $state.raw<Link>('connecting')
  let problem = $state('')
  // A phone would make the window small for everyone, so there it has to be asked for
  let fit = $state((localStorage.getItem('terminal-fit') ?? String(matchMedia('(pointer: fine)').matches)) === 'true')
  let held = $state.raw({ ctrl: false, alt: false })
  /** tmux's prefix, when its key can be sent. */
  let prefix = $state('')
  let view = $state.raw<View>()
  let dismissed = $state(false)
  /** The screen as text, while it is selected from. */
  let picking = $state<string>()
  /** The buttons of the header, which a phone has in a menu. */
  let more = $state(false)
  let size = $state(Number(localStorage.getItem('terminal-size')) || 14)
  let round = $state(0)

  /** What our tmux client shows. It is one of the session's, so that can change anywhere. */
  let showing = untrack(() => key)
  function turned(id: string) {
    showing = windowKey(at(hostOf(key), id))
    if (terminal) terminal.window = showing
    void windows.refresh()
    onturned(showing)
  }
  $effect(() => {
    if (key === showing) return
    showing = key
    round++
  })

  $effect(() => {
    void round
    let gone = false
    untrack(() => {
      link = 'connecting'
      held = { ctrl: false, alt: false }
      prefix = ''
      view = undefined
      dismissed = false
    })
    // A slow font must not hold the terminal up
    const font = Promise.race([ownFont(), pause(2500, new AbortController().signal).then(() => '')])
    void Promise.all([import('./lib/terminal'), font, document.fonts.load("14px 'Atkinson Hyperlegible Mono Variable'").catch(() => [])]).then(([{ WindowTerminal }, font]) => {
      if (gone) return
      terminal = new WindowTerminal(box, untrack(() => key), untrack(() => ({ size, font, fit })), (now) => {
        link = now
        if (now !== 'live') view = undefined
      })
      terminal.onReleased = () => (held = { ctrl: false, alt: false })
      terminal.onPrefix = (key) => (prefix = key)
      terminal.onView = (now) => (view = now)
      terminal.onZoom = sized
      terminal.onHold = () => (picking = terminal?.screen)
      terminal.onPalette = onpalette
      terminal.onTurned = turned
      terminal.onSwitch = onswitch
      const mine = terminal
      void ownFont().then((font) => { if (terminal === mine) mine.font = font })
      if (matchMedia('(pointer: fine)').matches) terminal.focus()
    }, () => { if (!gone) problem = 'The terminal did not load. Reload the page.' })
    return () => {
      gone = true
      terminal?.dispose()
      terminal = undefined
    }
  })
  onMount(() => void windows.refresh())

  const fine = () => matchMedia('(pointer: fine)').matches
  function sized(to: number) {
    size = Math.min(28, Math.max(8, to))
    localStorage.setItem('terminal-size', String(size))
    if (terminal) terminal.fontSize = size
  }
  $effect(() => {
    void prefs.theme
    terminal?.recolour()
  })
  function resize() {
    fit = !fit
    localStorage.setItem('terminal-fit', String(fit))
    if (terminal) terminal.fit = fit
    if (fine()) terminal?.focus()
  }
  function hold(which: 'ctrl' | 'alt') {
    if (!terminal) return
    held = terminal.held = { ...terminal.held, [which]: !terminal.held[which] }
  }
  async function paste() {
    try {
      const text = await navigator.clipboard.readText()
      if (text) terminal?.paste(text)
    } catch {
      toast('This browser did not let the clipboard be read. Allow it for this page, or paste with the keyboard.')
    }
  }
  function toBottom() {
    terminal?.bottom()
    view = view && { ...view, mode: false }
  }

  let timer = 0
  let repeated = false
  const release = () => clearTimeout(timer)
  onMount(() => release)
  /** A key that goes on while it is held. */
  const repeating = (key: Key) => ({
    onpointerdown: () => {
      repeated = false
      release()
      timer = window.setTimeout(() => {
        repeated = true
        terminal?.press(key)
        timer = window.setInterval(() => terminal?.press(key), 60)
      }, 400)
    },
    onpointerup: release,
    onpointercancel: release,
    onpointerleave: release,
    // By the keyboard there is a click only
    onclick: () => { if (!repeated) terminal?.press(key); repeated = false },
  })

  /** Keeps the keyboard of a phone open. */
  const stay = (event: Event) => { if ((event.target as Element).closest('button, a')) event.preventDefault() }
  function outside(event: Event) {
    if (more && !(event.target as Element).closest?.('.tools, .more')) more = false
  }
</script>

<svelte:window onpointerdowncapture={outside} onkeydown={(e) => { if (e.key === 'Escape') more = false }} />

<article>
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <header onpointerdown={stay}>
    <a class="back" href="#/" aria-label="All conversations"><ChevronLeft /></a>
    <span class="glyph"><ProgramIcon of={talk?.agent ?? shown?.command ?? 'sh'} /></span>
    <div class="about" title="Ctrl Shift Space: commands. Alt T: the chat of an agent">
      <h2>{name}</h2>
      <p>
        {#if sessions.several}<span class="extra"><Server />{sessions.on(hostOf(key))?.label}</span>{/if}
        {#if shown}<span class="mono">{shown.sessionName}:{shown.index}</span><span class="extra"><Folder />{shortPath(shown.cwd)}</span>{/if}
      </p>
    </div>
    <div class={['tools', { open: more }]}>
      <button class="plain icon" aria-label="Smaller text" title="Smaller text" onclick={() => sized(size - 1)}><AArrowDown /><span>Smaller text</span></button>
      <button class="plain icon" aria-label="Larger text" title="Larger text" onclick={() => sized(size + 1)}><AArrowUp /><span>Larger text</span></button>
      <button class="plain" aria-pressed={fit} title={fit ? 'The tmux window takes the size of this terminal while you use it' : 'The tmux window keeps the size its other viewers give it'} onclick={() => { more = false; resize() }}><Scaling /><span>Fit window</span></button>
    </div>
    {#if talk}<ViewSwitch session={talk} view="terminal" />{/if}
    <button class="plain icon more" aria-label="Terminal options" aria-expanded={more} onclick={() => (more = !more)}><EllipsisVertical /></button>
  </header>

  <div class="stage">
    <div class="box" bind:this={box} {@attach context(() => terminal && selectionMenu(terminal.selection, (text) => { terminal?.paste(text); terminal?.focus() }))}></div>
    {#if !fit && !dismissed && view && view.cols > view.shown}
      <div class="wide" role="status" onpointerdown={stay}>
        <span>{view.cols} columns, {view.shown} shown</span>
        <button onclick={resize}>Fit</button>
        <button class="plain icon" aria-label="Dismiss" onclick={() => (dismissed = true)}><X /></button>
      </div>
    {/if}
    {#if view?.mode}
      <button class="bottom" aria-label="To the bottom" title="Leave tmux's history" onpointerdown={stay} onclick={toBottom}><ArrowDownToLine /></button>
    {/if}
    {#if problem || link === 'lost' || link === 'ended'}
      <div class="over" role="status">
        <p>{problem || (link === 'lost' ? 'Connection lost. Trying again. If it stays away, reload to sign in.' : 'This terminal has ended or was detached.')}</p>
        {#if link === 'ended'}<button class="primary" onclick={() => round++}>Open it again</button>{/if}
      </div>
    {/if}
  </div>

  <div class="keys" role="toolbar" tabindex="-1" aria-label="Keys" onpointerdown={stay} oncontextmenu={(e) => e.preventDefault()}>
    <div class="row">
      <button class="esc" onclick={() => terminal?.press('esc')}>Esc</button>
      <button class="tab" onclick={() => terminal?.press('tab')}>Tab</button>
      <button class="ctrl" aria-pressed={held.ctrl} onclick={() => hold('ctrl')}>Ctrl</button>
      <button aria-pressed={held.alt} onclick={() => hold('alt')}>Alt</button>
      {#if prefix}<button title="tmux's prefix, {prefix}" onclick={() => terminal?.press('prefix')}>Prefix</button>{/if}
      <button aria-label="Paste" title="Paste" onclick={paste}><ClipboardPaste /></button>
      <button aria-label="Keyboard" title="Show or hide the keyboard" onclick={() => terminal?.keyboard()}><Keyboard /></button>
    </div>
    <div class="row">
      <button class="arrow" aria-label="Left" {...repeating('left')}><ArrowLeft /></button>
      <button class="arrow" aria-label="Up" {...repeating('up')}><ArrowUp /></button>
      <button class="arrow" aria-label="Down" {...repeating('down')}><ArrowDown /></button>
      <button class="arrow" aria-label="Right" {...repeating('right')}><ArrowRight /></button>
      <button {...repeating('pgup')}>PgUp</button>
      <button class="interrupt" onclick={() => terminal?.press('interrupt')}>^C</button>
      <button onclick={() => terminal?.press('/')}>/</button>
      <button onclick={() => terminal?.press('|')}>|</button>
    </div>
  </div>
</article>

{#if picking !== undefined}
  <dialog class="pick" aria-label="Select text" {@attach (node) => node.showModal()} onclose={() => (picking = undefined)}>
    <h2>Select text</h2>
    <pre>{picking}</pre>
    <div class="actions">
      <button onclick={() => void copyText(picking!)}>Copy all</button>
      <button class="primary" onclick={(e) => e.currentTarget.closest('dialog')!.close()}>Done</button>
    </div>
  </dialog>
{/if}

<style>
  article { display: flex; flex-direction: column; height: 100%; }
  header { position: relative; display: flex; align-items: center; gap: 0.4rem; padding: 0.45rem 0.6rem 0.45rem 1.25rem; border-bottom: 1px solid var(--edge); }
  .back, .more { display: none; }
  .back { color: inherit; font-size: 1.4rem; }
  .glyph { display: grid; place-items: center; width: 2.2rem; height: 2.2rem; margin-right: 0.45rem; border-radius: 12px; background: var(--well); color: var(--link); }
  .about { flex: 1; min-width: 0; }
  h2 { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 1.05rem; line-height: 1.35; }
  .about p { display: flex; gap: 1rem; min-height: 1.1rem; overflow: hidden; color: var(--quiet); font-size: 0.8rem; line-height: 1.35; white-space: nowrap; }
  .about p span { display: inline-flex; align-items: center; gap: 0.35rem; }
  .mono { font-family: var(--mono); }
  .tools { display: flex; gap: 0.4rem; }
  .tools .icon span { display: none; }
  button[aria-pressed='true'] { color: var(--yellow); }
  .stage { position: relative; flex: 1; min-height: 0; padding: 0.75rem 0.5rem 0.5rem 0.9rem; background: var(--paper); }
  .box { height: 100%; overflow: hidden; touch-action: none; }
  .box :global(.pictures) { position: absolute; top: 0; left: 0; width: 100%; height: 100%; pointer-events: none; }
  /* Above the layers of xterm.js */
  .over { position: absolute; z-index: 5; inset: auto 0 1.5rem; display: flex; align-items: center; justify-content: center; gap: 1rem; width: max-content; max-width: calc(100% - 2rem); margin-inline: auto; padding: 0.6rem 0.7rem 0.6rem 1.25rem; border: 1px solid var(--edge); border-radius: 18px; background: var(--solid); box-shadow: var(--shadow); }
  .wide { position: absolute; z-index: 5; top: 0.4rem; right: 0.4rem; display: flex; align-items: center; gap: 0.4rem; max-width: calc(100% - 0.8rem); padding: 0.15rem 0.2rem 0.15rem 0.8rem; border: 1px solid var(--edge); border-radius: 999px; background: var(--solid); box-shadow: var(--shadow); color: var(--quiet); font-size: 0.85rem; white-space: nowrap; }
  .wide button { position: relative; min-height: 2rem; padding: 0 0.8rem; border-radius: 999px; }
  .wide button.icon { width: 2rem; padding: 0; }
  .wide button::after, .bottom::after { content: ''; position: absolute; inset: -0.3rem 0; }
  .bottom { position: absolute; z-index: 5; right: 0.75rem; bottom: 0.75rem; width: 2.75rem; height: 2.75rem; padding: 0; border-radius: 50%; box-shadow: var(--shadow); }
  .keys { display: none; flex-direction: column; gap: 0.25rem; padding: 0.25rem 0.25rem max(0.25rem, env(safe-area-inset-bottom)); }
  .row { display: flex; gap: 0.25rem; }
  .keys button { flex: 1; min-width: 0; min-height: 2.65rem; padding: 0; border-radius: 10px; font-size: 0.85rem; touch-action: manipulation; -webkit-user-select: none; user-select: none; -webkit-touch-callout: none; }
  .keys button[aria-pressed='true'] { border-color: var(--yellow); }
  .pick { width: min(60rem, calc(100vw - 1rem)); padding: 0.9rem; }
  .pick h2 { margin-bottom: 0.6rem; }
  .pick pre { max-height: 60dvh; margin: 0; padding: 0.6rem; overflow: auto; border-radius: 12px; background: var(--well); font-size: 0.78rem; line-height: 1.4; -webkit-user-select: text; user-select: text; }
  .pick .actions { margin-top: 0.75rem; }
  @media (pointer: coarse) { .keys { display: flex; } }
  /* With the keyboard up there is room for one row: it scrolls, the keys used most first */
  @media (pointer: coarse) and (max-height: 32rem) {
    .keys { flex-direction: row; overflow-x: auto; scrollbar-width: none; }
    .row { display: contents; }
    .keys button { flex: 1 0 2.65rem; order: 3; }
    .keys .esc, .keys .tab, .keys .ctrl { order: 0; }
    .keys .arrow { order: 1; }
    .keys .interrupt { order: 2; margin-left: 0.5rem; }
  }
  @media (max-width: 50rem) {
    .back { display: grid; flex: none; place-content: center; width: 2.5rem; height: 2.5rem; margin-right: -0.25rem; }
    header { gap: 0.25rem; padding: 0.1rem 0.25rem; }
    .glyph { display: none; }
    .about { display: flex; align-items: baseline; gap: 0.5rem; margin-left: 0.25rem; }
    .about p { flex: none; max-width: 45%; }
    .about .extra { display: none; }
    .more { display: inline-flex; flex: none; }
    .tools { position: absolute; top: calc(100% + 0.25rem); right: 0.25rem; z-index: 10; display: none; flex-direction: column; gap: 0.1rem; min-width: 13rem; padding: 0.35rem; border: 1px solid var(--edge); border-radius: 16px; background: var(--solid); box-shadow: var(--shadow); }
    .tools.open { display: flex; }
    .tools button, .tools button.icon { justify-content: flex-start; width: auto; min-height: 2.75rem; padding: 0 0.8rem; }
    .tools .icon span { display: inline; }
    .stage { padding: 0.4rem 0.2rem 0.2rem 0.4rem; }
  }
</style>
