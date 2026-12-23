<script lang="ts">
  import { AArrowDown, AArrowUp, ArrowDown, ArrowLeft, ArrowRight, ArrowUp, ChevronLeft, Folder, Scaling, Server } from '@lucide/svelte'
  import { onMount, untrack } from 'svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import ViewSwitch from './ViewSwitch.svelte'
  import { at, hostOf, windowId, windowKey } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { selectionMenu } from './lib/menus'
  import { pause } from './lib/api'
  import { ownFont } from './lib/font'
  import type { Link, WindowTerminal } from './lib/terminal'
  import { sessions } from './lib/sessions.svelte'
  import { shortPath } from './lib/timeline'
  import { windows } from './lib/windows.svelte'

  let { window: key, onturned, onswitch }: { window: string; onturned: (key: string) => void; onswitch: () => void } = $props()

  let shown = $derived(windows.find(key))
  let talk = $derived(sessions.all.find((s) => s.windowId === windowId(key)))
  let name = $derived(shown?.name ?? talk?.windowName ?? 'Terminal')

  let box: HTMLElement
  let terminal: WindowTerminal | undefined
  let link = $state.raw<Link>('connecting')
  let problem = $state('')
  // A phone would make the window small for everyone, so there it has to be asked for
  let fit = $state((localStorage.getItem('terminal-fit') ?? String(matchMedia('(pointer: fine)').matches)) === 'true')
  let ctrl = $state(false)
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
    untrack(() => (link = 'connecting'))
    // A slow font must not hold the terminal up
    const font = Promise.race([ownFont(), pause(2500, new AbortController().signal).then(() => '')])
    void Promise.all([import('./lib/terminal'), font, document.fonts.load("14px 'Atkinson Hyperlegible Mono Variable'").catch(() => [])]).then(([{ WindowTerminal }, font]) => {
      if (gone) return
      terminal = new WindowTerminal(box, untrack(() => key), untrack(() => ({ size, font, fit })), (now) => (link = now))
      terminal.onCtrl = () => (ctrl = false)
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

  function zoom(by: number) {
    size = Math.min(28, Math.max(8, size + by))
    localStorage.setItem('terminal-size', String(size))
    if (terminal) terminal.fontSize = size
  }
  function resize() {
    fit = !fit
    localStorage.setItem('terminal-fit', String(fit))
    if (terminal) terminal.fit = fit
    terminal?.focus()
  }
  function hold() {
    ctrl = !ctrl
    if (terminal) terminal.ctrl = ctrl
    terminal?.focus()
  }
  /** Keeps the keyboard of a phone open. */
  const stay = (event: Event) => event.preventDefault()
</script>

<article>
  <header>
    <a class="back" href="#/" aria-label="All conversations"><ChevronLeft /></a>
    <span class="glyph"><ProgramIcon of={talk?.agent ?? shown?.command ?? 'sh'} /></span>
    <div class="about">
      <h2>{name}</h2>
      <p>
        {#if sessions.several}<span><Server />{sessions.on(hostOf(key))?.label}</span>{/if}
        {#if shown}<span class="mono">{shown.sessionName}:{shown.index}</span><span><Folder />{shortPath(shown.cwd)}</span>{/if}
      </p>
    </div>
    <button class="plain icon small" aria-label="Smaller text" title="Smaller text" onclick={() => zoom(-1)}><AArrowDown /></button>
    <button class="plain icon small" aria-label="Larger text" title="Larger text" onclick={() => zoom(1)}><AArrowUp /></button>
    <button class="plain" aria-pressed={fit} title={fit ? 'The tmux window takes the size of this terminal while you use it' : 'The tmux window keeps the size its other viewers give it'} onclick={resize}><Scaling /><span>Fit window</span></button>
    {#if talk}<ViewSwitch session={talk} view="terminal" />{/if}
  </header>

  <div class="stage">
    <div class="box" bind:this={box} {@attach context(() => terminal && selectionMenu(terminal.selection, (text) => terminal?.paste(text)))}></div>
    {#if problem || link === 'lost' || link === 'ended'}
      <div class="over" role="status">
        <p>{problem || (link === 'lost' ? 'Connection lost. Trying again. If it stays away, reload to sign in.' : 'This terminal has ended or was detached.')}</p>
        {#if link === 'ended'}<button class="primary" onclick={() => round++}>Open it again</button>{/if}
      </div>
    {/if}
  </div>

  <div class="keys" role="toolbar" tabindex="-1" aria-label="Keys" onpointerdown={stay}>
    <button onclick={() => terminal?.press('esc')}>Esc</button>
    <button onclick={() => terminal?.press('tab')}>Tab</button>
    <button aria-pressed={ctrl} onclick={hold}>Ctrl</button>
    <button aria-label="Left" onclick={() => terminal?.press('left')}><ArrowLeft /></button>
    <button aria-label="Up" onclick={() => terminal?.press('up')}><ArrowUp /></button>
    <button aria-label="Down" onclick={() => terminal?.press('down')}><ArrowDown /></button>
    <button aria-label="Right" onclick={() => terminal?.press('right')}><ArrowRight /></button>
    <button onclick={() => terminal?.press('interrupt')}>^C</button>
  </div>
</article>

<style>
  article { display: flex; flex-direction: column; height: 100%; }
  header { display: flex; align-items: center; gap: 0.4rem; padding: 0.8rem 0.9rem 0.8rem 1.25rem; border-bottom: 1px solid var(--edge); }
  .back { display: none; color: inherit; font-size: 1.4rem; }
  .glyph { display: grid; place-items: center; width: 2.4rem; height: 2.4rem; margin-right: 0.45rem; border-radius: 13px; background: var(--well); color: var(--link); }
  .about { flex: 1; min-width: 0; }
  h2 { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 1.18rem; line-height: 1.35; }
  .about p { display: flex; gap: 1.1rem; min-height: 1.35rem; overflow: hidden; color: var(--quiet); font-size: 0.875rem; white-space: nowrap; }
  .about p span { display: inline-flex; align-items: center; gap: 0.35rem; }
  .mono { font-family: var(--mono); }
  button[aria-pressed='true'] { color: var(--yellow); }
  .stage { position: relative; flex: 1; min-height: 0; padding: 0.75rem 0.5rem 0.5rem 0.9rem; background: #12161f; }
  .box { height: 100%; overflow: hidden; touch-action: none; }
  .over { position: absolute; inset: auto 0 1.5rem; display: flex; align-items: center; justify-content: center; gap: 1rem; width: max-content; max-width: calc(100% - 2rem); margin-inline: auto; padding: 0.6rem 0.7rem 0.6rem 1.25rem; border: 1px solid var(--edge); border-radius: 18px; background: var(--solid); box-shadow: var(--shadow); }
  .keys { display: none; gap: 0.35rem; padding: 0.4rem 0.4rem max(0.4rem, env(safe-area-inset-bottom)); }
  .keys button { flex: 1; min-width: 0; padding: 0; font-size: 0.9rem; }
  @media (pointer: coarse) { .keys { display: flex; } }
  @media (max-width: 50rem) {
    .back { display: grid; place-content: center; width: 2.5rem; height: 2.5rem; margin: 0 -0.5rem 0 -0.25rem; }
    header { gap: 0.25rem; padding: 0.6rem 0.5rem 0.6rem 0.75rem; }
    .glyph { display: none; }
    .about { margin-left: 0.5rem; }
    header button { width: 2.5rem; padding: 0; }
    header button span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
    .stage { padding: 0.4rem 0.2rem 0.2rem 0.4rem; }
  }
</style>
