<script lang="ts">
  import { AArrowDown, AArrowUp, ArrowDownToLine, ClipboardPaste, CloudOff, EllipsisVertical, Folder, Keyboard, Scaling, X, Maximize2, RotateCw, Copy } from '@lucide/svelte'
  import CloseButton from './CloseButton.svelte'
  import HostIcon from './HostIcon.svelte'
  import { onMount, untrack } from 'svelte'
  import TerminalKeys from './TerminalKeys.svelte'
  import AgentMark from './AgentMark.svelte'
  import MoveBar from './MoveBar.svelte'
  import MenuButton from './MenuButton.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import ViewSwitch from './ViewSwitch.svelte'
  import { renew, terminalCode } from './lib/ahead'
  import { unfinished } from './lib/unfinished'
  import { at, hostOf, windowId, windowKey, windowPlace } from './lib/hosts'
  import { closing } from './lib/closing.svelte'
  import { context } from './lib/menu.svelte'
  import { copyText } from './lib/copy'
  import type { Act } from './lib/extrakeys'
  import { extraKeys } from './lib/extrakeys.svelte'
  import { FREE } from './lib/keys'
  import { toast } from './lib/toasts.svelte'
  import { phone } from './lib/layout'
  import { app, selectionMenu } from './lib/menus'
  import { pause } from './lib/api'
  import { allFaces, ownFont } from './lib/font'
  import { use } from './lib/ready'
  import type { Link, View, WindowTerminal } from './lib/terminal'
  import { sessions } from './lib/sessions.svelte'
  import { sizing } from './lib/sizing.svelte'
  import { shortPath } from './lib/timeline'
  import { native } from './lib/native.svelte'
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
  // With tmux's `window-size latest` the window is this small only until another client is used again
  let fit = $state(localStorage.getItem('terminal-fit') !== 'false')
  let held = $state.raw(FREE)
  let locked = $state.raw(FREE)
  let keysHidden = $state(false)
  /** tmux's prefix, when its key can be sent. */
  let prefix = $state('')
  let view = $state.raw<View>()
  let dismissed = $state(false)
  /** The screen as text, while it is selected from. */
  let picking = $state<string>()
  /** The buttons of the header, which a phone has in a menu. */
  let more = $state(false)
  const USUAL = 14
  let size = $state(Number(localStorage.getItem('terminal-size')) || USUAL)
  let round = $state(0)
  /** Drawn without the GPU, whose picture stayed empty. */
  let plain = false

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
    // The tap that opened it; one on a key while it loads does not ask for a keyboard
    const tapped = navigator.userActivation?.isActive
    untrack(() => {
      link = 'connecting'
      held = locked = FREE
      prefix = ''
      view = undefined
      dismissed = false
    })
    // A slow font must not hold the terminal up: it comes later then. The page's own is small, and in its place
    const within = (ms: number, what: Promise<unknown>) => Promise.race([what.then((font) => (typeof font === 'string' ? font : ''), () => ''), pause(ms).then(() => '')])
    const font = within(300, ownFont()).then((own) => own || within(2500, document.fonts.load("14px 'Atkinson Hyperlegible Mono Variable'")))
    void Promise.all([terminalCode(), font]).then(([{ WindowTerminal }, font]) => {
      if (gone) return
      terminal = new WindowTerminal(box, untrack(() => key), untrack(() => ({ size, font, fit, gpu: !plain })), (now) => {
        link = now
        if (now !== 'live') view = undefined
        // They would have taken the line from it
        else void allFaces().then(() => { if (!gone) terminal?.redraw() })
      })
      terminal.onHeld = () => { if (terminal) ({ held, locked } = terminal) }
      terminal.onPrefix = (key) => (prefix = key)
      terminal.onView = (now) => (view = now)
      terminal.onZoom = sized
      terminal.onHold = () => (picking = terminal?.screen)
      terminal.onPalette = onpalette
      terminal.onTurned = turned
      terminal.onSwitch = onswitch
      terminal.onBlank = () => {
        if (plain) return
        plain = true
        round++
      }
      const mine = terminal
      void ownFont().then((font) => { if (terminal === mine) mine.font = font })
      // A phone brings up its keyboard with it, but only soon after a tap. Without one the field would have the focus
      // and no keyboard, and the key for the keyboard would take two taps
      if (fine() || (tapped && navigator.userActivation.isActive)) terminal.focus()
    }, async () => {
      if (!gone && (unfinished() || !(await renew()))) problem = "Couldn't load the terminal."
    })
    return () => {
      gone = true
      terminal?.dispose()
      terminal = undefined
    }
  })
  onMount(() => { use(); void windows.refresh(); void extraKeys.load() })
  $effect(() => { if (link !== 'connecting' || problem) native.drawn() })

  const fine = () => matchMedia('(pointer: fine)').matches
  function sized(to: number) {
    size = Math.min(28, Math.max(8, to))
    localStorage.setItem('terminal-size', String(size))
    if (terminal) terminal.fontSize = size
    sizing.show({ text: `${size} px`, reset: size === USUAL ? undefined : () => sized(USUAL) })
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
  /** The keys, without tmux's prefix when it is none that can be sent. */
  let layout = $derived({ ...extraKeys.layout, rows: extraKeys.layout.rows.map((row) => row.filter((k) => k?.action !== 'prefix' || prefix)) })
  function act({ keys, action }: Act) {
    if (keys) return terminal?.press(keys)
    if (action === 'prefix') terminal?.prefix()
    else if (action === 'paste') void paste()
    else if (action === 'toggle-keyboard') terminal?.keyboard()
    else if (action === 'show-keyboard' || action === 'hide-keyboard') terminal?.keyboard(action === 'show-keyboard')
    else if (action === 'hide-extra-keys') keysHidden = true
    else if (action === 'open-palette' || action === 'open-tmux-switcher') onpalette()
    else if (action === 'toggle-chat-view') onswitch()
    else if (action === 'open-left-sidebar') { if (phone.current) app.sidebar(); else location.hash = '#/' }
    else if (action === 'new-tmux-window') app.newTerminal(hostOf(key))
    else if (action === 'font-size-up' || action === 'font-size-down') sized(size + (action === 'font-size-up' ? 1 : -1))
    else terminal?.next(action === 'next-tmux-window')
  }
  async function paste() {
    try {
      const text = await navigator.clipboard.readText()
      if (text) terminal?.paste(text)
    } catch {
      toast('Clipboard access is blocked. Allow it for this page or paste with the keyboard.')
    }
  }
  function toBottom() {
    terminal?.bottom()
    view = view && { ...view, mode: false }
  }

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
    <MenuButton current={talk?.id ?? ''} />
    {#if talk}<AgentMark agent={talk.agent} color={talk.color} state={talk.state} />{:else}<span class="glyph"><ProgramIcon of={shown?.command ?? 'sh'} /></span>{/if}
    <div class="about" title="Ctrl Shift Space: search. Alt T: chat">
      <h2>{name}</h2>
      <p>
        {#if sessions.several}<span class="extra"><HostIcon host={hostOf(key)} />{sessions.on(hostOf(key))?.label}</span>{/if}
        {#if shown}<span class="mono">{windowPlace(shown.sessionName, shown.index)}</span><span class="extra"><Folder />{shortPath(shown.cwd)}</span>{/if}
      </p>
    </div>
    <div class={['tools', { open: more }]}>
      <button class="plain icon" aria-label="Smaller text" title="Smaller text" onclick={() => sized(size - 1)}><AArrowDown /><span>Smaller text</span></button>
      <button class="plain icon" aria-label="Larger text" title="Larger text" onclick={() => sized(size + 1)}><AArrowUp /><span>Larger text</span></button>
      <button class="plain" aria-pressed={fit} title={fit ? 'Resizes the tmux window to fit here' : 'Keeps the size of the tmux window'} onclick={() => { more = false; resize() }}><Scaling /><span>Fit window</span></button>
      <button class="plain paste" onclick={() => { more = false; void paste() }}><ClipboardPaste /><span>Paste</span></button>
      <button class="plain paste" onclick={() => { more = false; app.start('settings', undefined, '', 'keys') }}><Keyboard /><span>Edit keys</span></button>
      {#if shown && !talk}<button class="plain icon" aria-label="Close terminal" title="Close terminal" onclick={() => { more = false; closing.terminal = shown.id }}><X /><span>Close terminal</span></button>{/if}
    </div>
    <button class="plain icon more" aria-label="Terminal options" aria-expanded={more} onclick={() => (more = !more)}><EllipsisVertical /></button>
    <!-- Last, where the chat has it too -->
    {#if talk}<ViewSwitch session={talk} view="terminal" />{/if}
  </header>
  {#if talk}<MoveBar s={talk} full />{/if}

  <div class="stage" data-pinch>
    <div class="box" bind:this={box} {@attach context(() => terminal && selectionMenu(terminal.selection, (text) => { terminal?.paste(text); terminal?.focus() }))}></div>
    {#if !fit && !dismissed && view && view.cols > view.shown}
      <div class="wide" role="status" onpointerdown={stay}>
        <span>{view.cols} columns, {view.shown} shown</span>
        <button onclick={resize}><Maximize2 />Fit</button>
        <button class="plain icon" aria-label="Dismiss" onclick={() => (dismissed = true)}><X /></button>
      </div>
    {/if}
    {#if view?.mode}
      <button class="bottom" aria-label="Scroll to bottom" title="Scroll to bottom" onpointerdown={stay} onclick={toBottom}><ArrowDownToLine /></button>
    {/if}
    {#if keysHidden}
      <button class="bring" aria-label="Show keys" title="Show keys" onpointerdown={stay} onclick={() => (keysHidden = false)}><Keyboard /></button>
    {/if}
    {#if link === 'connecting' && !problem}<div class="over soon" role="status"><p>Connecting…</p></div>{/if}
    {#if problem || link === 'lost' || link === 'ended'}
      <div class={['over', { lost: problem || link === 'lost' }]} role="alert">
        {#if problem || link === 'lost'}<CloudOff />{/if}
        <p>{problem || (link === 'lost' ? 'Connection lost. Retrying. If this continues, reload the page.' : 'Terminal closed or detached.')}</p>
        {#if problem}<button class="plain" onclick={() => location.reload()}><RotateCw />Reload</button>{/if}
        {#if link === 'ended'}<button class="primary" onclick={() => round++}><RotateCw />Reopen</button>{/if}
      </div>
    {/if}
  </div>

  {#if !keysHidden}
    <div class="below"><TerminalKeys {layout} {held} {locked} onact={act} onhold={(which, how) => terminal?.hold(which, how)} /></div>
  {/if}
</article>

{#if picking !== undefined}
  <dialog class="window pick" aria-label="Select text" {@attach (node) => node.showModal()} onclose={() => (picking = undefined)}>
    <div class="head"><h2>Select text</h2></div>
    <pre>{picking}</pre>
    <div class="actions">
      <button onclick={() => void copyText(picking!)}><Copy />Copy all</button>
    </div>
    <CloseButton />
  </dialog>
{/if}

<style>
  article { display: flex; flex-direction: column; height: 100%; }
  header { position: relative; display: flex; align-items: center; gap: 0.4rem; padding: 0.45rem 0.6rem 0.45rem 1.25rem; border-bottom: 1px solid var(--edge); }
  .more { display: none; }
  header > :global(.mark) { width: 2.2rem; height: 2.2rem; margin-right: 0.45rem; border-radius: 12px; }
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
  /* Most are there before one could read it */
  .soon { animation: late 0.2s 0.8s backwards; }
  @keyframes late { from { opacity: 0; } }
  .over { position: absolute; z-index: 5; inset: auto 0 1.5rem; display: flex; align-items: center; justify-content: center; gap: 1rem; width: max-content; max-width: calc(100% - 2rem); margin-inline: auto; padding: 0.6rem 0.7rem 0.6rem 1.25rem; border: 1px solid var(--edge); border-radius: 18px; background: var(--solid); box-shadow: var(--shadow); }
  .over.lost { border-color: color-mix(in oklab, var(--failed) 70%, transparent); background: color-mix(in oklab, var(--failed) 26%, var(--page)); }
  .over.lost > :global(svg) { width: 1.4rem; height: 1.4rem; color: var(--failed); }
  .wide { position: absolute; z-index: 5; top: 0.4rem; right: 0.4rem; display: flex; align-items: center; gap: 0.4rem; max-width: calc(100% - 0.8rem); padding: 0.15rem 0.2rem 0.15rem 0.8rem; border: 1px solid var(--edge); border-radius: 999px; background: var(--solid); box-shadow: var(--shadow); color: var(--quiet); font-size: 0.85rem; white-space: nowrap; }
  .wide button { position: relative; min-height: 2rem; padding: 0 0.8rem; border-radius: 999px; }
  .wide button.icon { width: 2rem; padding: 0; }
  .wide button::after, .bottom::after { content: ''; position: absolute; inset: -0.3rem 0; }
  .bottom { position: absolute; z-index: 5; right: 0.75rem; bottom: 0.75rem; width: 2.75rem; height: 2.75rem; padding: 0; border-radius: 50%; box-shadow: var(--shadow); }
  .bring { position: absolute; z-index: 5; right: 0.75rem; bottom: 0.75rem; display: none; width: 2.75rem; height: 2.75rem; padding: 0; border-radius: 50%; box-shadow: var(--shadow); }
  .bottom:has(~ .bring) { right: 4.25rem; }
  .below, .paste { display: none; }
  .pick { width: min(60rem, calc(100vw - 1rem)); }
  .pick pre { max-height: 60dvh; margin: 0; padding: 0.6rem; overflow: auto; border-radius: 12px; background: var(--well); font-size: 0.78rem; line-height: 1.4; -webkit-user-select: text; user-select: text; }
  .pick .actions { margin-top: 0.75rem; }
  @media (pointer: coarse) {
    .below { display: block; }
    .bring, .paste { display: inline-flex; }
  }
  @media (max-width: 50rem) {
    header { gap: 0.25rem; padding: 0.1rem 0.25rem 0.1rem 0.75rem; }
    .glyph, header > :global(.mark) { display: none; }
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
