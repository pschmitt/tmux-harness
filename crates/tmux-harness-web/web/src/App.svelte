<script lang="ts">
  import { ArrowDown, ArrowLeftRight, ArrowUp, Bell, BellOff, Cpu, Download, History as Clock, LogOut, Network, Palette as Paint, PanelLeft, Plus, Shield, SquareTerminal, SunMoon } from '@lucide/svelte'
  import { onMount, tick } from 'svelte'
  import { fly } from 'svelte/transition'
  import CloseDialog from './CloseDialog.svelte'
  import ContextMenu from './ContextMenu.svelte'
  import ConversationView from './ConversationView.svelte'
  import Harness from './Harness.svelte'
  import History from './History.svelte'
  import Move from './Move.svelte'
  import Moving from './Moving.svelte'
  import NewSession from './NewSession.svelte'
  import Palette, { type Command } from './Palette.svelte'
  import SessionList from './SessionList.svelte'
  import TerminalView from './TerminalView.svelte'
  import { account } from './lib/account.svelte'
  import { call, reason } from './lib/api'
  import { ring, toggleBell } from './lib/bell'
  import { choices, modelName } from './lib/controls'
  import { controls } from './lib/controls.svelte'
  import { at, hostOf, split, term, windowId, windowKey } from './lib/hosts'
  import { moving } from './lib/move.svelte'
  import { folded, motion, prefs, schemes, setScheme, setSlim, setTheme, themes } from './lib/prefs.svelte'
  import { grouped, needsYou, sessions } from './lib/sessions.svelte'
  import { shortPath } from './lib/timeline'
  import { installing, watchClicks } from './lib/pwa.svelte'
  import { app } from './lib/menus'
  import { dismiss, toast, toasts } from './lib/toasts.svelte'
  import { windows } from './lib/windows.svelte'

  const fromHash = () => (location.hash.startsWith('#/s/') ? decodeURIComponent(location.hash.slice(4)) : '')
  const link = (id: string) => (id ? `#/s/${encodeURIComponent(id)}` : '#/')

  const terminalFromHash = () => /^#\/t\/((?:[\w.-]+\/)?\d+)$/.exec(location.hash)?.[1] ?? ''

  let current = $state(fromHash())
  /** The tmux window whose terminal is open, as in `windowKey`. */
  let terminal = $state(terminalFromHash())
  /** The host of what is open: where new things go. */
  let here = $derived(hostOf(current || terminal))
  /** The host the open sheet starts with. */
  let place = $state('')
  let sheet = $state<'new' | 'history' | 'palette'>()

  function start(what: 'new' | 'history', on = here) {
    place = on
    sheet = what
  }
  function open(id: string) {
    sheet = undefined
    location.hash = link(id)
  }
  function openTerminal(id: string) {
    sheet = undefined
    location.hash = `#/t/${windowKey(id)}`
  }
  async function newTerminal(on = here) {
    const shown = [windows.find(terminal)?.session, sessions.find(current)?.tmuxSession]
    const others = [...windows.all.map((w) => w.session), ...sessions.all.map((s) => s.tmuxSession)]
    const session = [...shown, ...others].find((s) => s && hostOf(s) === on)
    if (!session) return toast('tmux is not running')
    try {
      const { id } = await call<{ id: string }>('POST', term(on, 'windows'), { session: split(session)[1] })
      await windows.refresh()
      openTerminal(at(on, id))
    } catch (error) {
      toast(`No new terminal: ${reason(error)}`)
    }
  }
  function replaced(old: string, now: string) {
    if (current !== old) return
    history.replaceState(null, '', link(now))
    current = headed.current = now
  }
  /** The open terminal went to another window of its session. */
  function turned(key: string) {
    if (!terminal || headed.terminal !== terminal) return
    history.replaceState(null, '', `#/t/${key}`)
    terminal = headed.terminal = key
  }
  /** From the conversation to its terminal and back. */
  function flip() {
    const s = current ? sessions.find(current) : sessions.all.find((s) => s.windowId === windowId(terminal))
    if (s?.windowId) location.replace(current ? `#/t/${windowKey(s.windowId)}` : link(s.id))
  }
  /** The shortcuts of the installed app's icon. */
  function shortcut() {
    const what = { '#/new': 'new', '#/history': 'history' }[location.hash] as 'new' | 'history' | undefined
    if (!what) return
    history.replaceState(null, '', link(''))
    start(what)
  }
  /** Where the view is going; a view transition shows it a frame later. */
  let headed = { current: fromHash(), terminal: terminalFromHash() }
  function moved() {
    shortcut()
    const next = fromHash()
    const nextTerminal = terminalFromHash()
    // Not against what is shown: back again before that frame (Close, then Reopen) would keep the closed view
    if (next === headed.current && nextTerminal === headed.terminal) return
    headed = { current: next, terminal: nextTerminal }
    const show = () => { current = next; terminal = nextTerminal; return tick() }
    if (!document.startViewTransition || !motion(1)) void show()
    // One that is skipped or times out still shows the new view; only its animation is lost
    else document.startViewTransition(show).ready.catch(() => {})
  }
  /** The conversation above or below in the list. */
  function step(by: number) {
    const ids = grouped(sessions.all).flatMap((g) => g.sessions.map((s) => s.id))
    if (ids.length) open(ids[(ids.indexOf(current) + by + ids.length + (current ? 0 : by < 0 ? 1 : 0)) % ids.length]!)
  }
  const after = <T,>(all: readonly T[], one: T) => all[(all.indexOf(one) + 1) % all.length]!
  const bell = async () => toast(await toggleBell())
  Object.assign(app, { start, newTerminal: (on?: string) => void newTerminal(on), bell })

  function move(): Command[] {
    const s = sessions.find(current)
    return s ? [{ name: 'Move to another tmux session', hint: "This conversation's tmux window", icon: ArrowLeftRight, run: () => moving.start(s) }] : []
  }

  /** Model and mode of the conversation that is open. */
  function settings(): Command[] {
    const s = sessions.find(current)
    if (!s) return []
    const can = choices(s.agent)
    return [
      ...(can.model ? [{ name: 'Switch model', hint: s.model ? `Now ${modelName(s.model)}` : 'Of this conversation', icon: Cpu, run: () => (controls.picking = { id: s.id, what: 'model' }) }] : []),
      ...can.modes.filter((m) => m.id !== s.permissionMode).map((m) => ({ name: `Permission mode: ${m.label}`, hint: m.hint, icon: Shield, run: () => void controls.to(s, 'mode', m.id) })),
    ]
  }

  let commands = $derived<Command[]>([
    ...settings(),
    ...move(),
    ...(sessions.find(current)?.windowId ? [{ name: 'Show the terminal', hint: 'Of this conversation', keys: 'Alt T', icon: SquareTerminal, run: flip }] : []),
    { name: 'New conversation', keys: 'Alt N', icon: Plus, run: () => start('new') },
    { name: 'New terminal', hint: 'A shell in a new tmux window', icon: SquareTerminal, run: () => void newTerminal() },
    ...sessions.hosts.filter((h) => h.name !== here && h.link === 'live').map((h) => ({ name: `New terminal on ${h.label}`, icon: SquareTerminal, run: () => void newTerminal(h.name) })),
    { name: 'History', hint: 'Reopen a recorded conversation', keys: 'Alt H', icon: Clock, run: () => start('history') },
    { name: folded() ? 'Expand the sidebar' : 'Collapse the sidebar', keys: 'Alt B', icon: PanelLeft, run: () => void setSlim(!prefs.slim) },
    { name: 'Overview', hint: 'All windows on one board', icon: Network, run: () => open('') },
    ...(account.user ? [{ name: 'Sign out', hint: `${account.user}, in this browser`, icon: LogOut, run: () => void account.signOut() }] : []),
    ...windows.all.map((w) => ({ name: `Terminal: ${w.name}`, hint: `${w.sessionName}:${w.index} in ${shortPath(w.cwd)}${sessions.several ? ` on ${sessions.on(w.host)?.label}` : ''}`, key: w.id, program: w.command, icon: SquareTerminal, run: () => openTerminal(w.id) })),
    { name: 'Next conversation', keys: 'Alt ↓', icon: ArrowDown, run: () => step(1) },
    { name: 'Previous conversation', keys: 'Alt ↑', icon: ArrowUp, run: () => step(-1) },
    ...(installing.prompt ? [{ name: 'Install as an app', hint: 'In a window of its own', icon: Download, run: () => void installing.ask() }] : []),
    { name: prefs.bell ? 'Turn the bell off' : 'Turn the bell on', hint: 'Rings when an agent needs you or is done', icon: prefs.bell ? BellOff : Bell, run: () => void bell() },
    ...themes.filter((t) => t !== prefs.theme).map((t) => ({ name: `Theme: ${t}`, hint: 'Colours', icon: Paint, run: () => setTheme(t) })),
    { name: `Light or dark: ${after(schemes, prefs.scheme)}`, hint: `Now ${prefs.scheme}`, icon: SunMoon, run: () => setScheme(after(schemes, prefs.scheme)) },
  ])

  function onkeydown(event: KeyboardEvent) {
    // Keys in a terminal are the terminal's
    if ((event.target as Element).closest?.('.xterm')) return
    if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === 'k') {
      event.preventDefault()
      if (!document.querySelector('dialog[open]')) sheet = 'palette'
      return
    }
    if (document.querySelector('dialog[open]')) return
    if (event.altKey && !event.ctrlKey && !event.metaKey) {
      const run = { ArrowDown: () => step(1), ArrowUp: () => step(-1), KeyN: () => start('new'), KeyH: () => start('history'), KeyB: () => void setSlim(!prefs.slim), KeyT: flip }[event.code]
      if (!run) return
      event.preventDefault()
      run()
    } else if (event.key === '/' && !(event.target as Element).closest?.('input, textarea, select')) {
      const prompt = document.querySelector<HTMLElement>('footer textarea')
      if (prompt) event.preventDefault()
      prompt?.focus()
    }
  }

  onMount(() => {
    const stop = new AbortController()
    sessions.onReplaced = replaced
    sessions.follow(stop.signal)
    watchClicks(open)
    shortcut()
    return () => stop.abort()
  })
  void account.check()

  // Windows come and go with conversations, and while one looks elsewhere
  let held = $derived([...sessions.all.map((s) => `${s.windowId} ${s.tmuxSession} ${s.windowIndex}`), ...sessions.hosts.map((h) => h.link)].join())
  $effect(() => { void [held, terminal, sheet === 'palette']; void windows.refresh() })

  $effect(() => ring(sessions.all, current, open))

  let waiting = $derived(sessions.all.filter(needsYou).length)
  // On the icon of the installed app
  $effect(() => void navigator.setAppBadge?.(waiting).catch(() => {}))
  let shown = $derived(sessions.find(current))
  let title = $derived(shown?.title ?? windows.find(terminal)?.name ?? (sessions.host || 'tmux-harness'))
</script>

<svelte:window onhashchange={moved} {onkeydown} onfocus={() => void windows.refresh()} />
<svelte:head><title>{waiting ? `(${waiting}) ` : ''}{title}</title></svelte:head>

<div class={["app", shown?.state, { reading: current || terminal }]}>
  <SessionList {current} {terminal} onterminal={() => void newTerminal()} onnew={() => start('new')} onhistory={() => start('history')} onpalette={() => (sheet = 'palette')} onbell={bell} />
  <main>
    {#if current}
      {#key current}
        <ConversationView id={current} onreplaced={(now) => replaced(current, now)} />
      {/key}
    {:else if terminal}
      <TerminalView window={terminal} onturned={turned} onswitch={flip} onpalette={() => (sheet = 'palette')} />
    {:else}
      <Harness onnew={(host) => { place = host; sheet = 'new' }} />
    {/if}
  </main>
</div>

{#if sheet === 'new'}
  <NewSession host={place} onclose={() => (sheet = undefined)} onopen={open} />
{:else if sheet === 'history'}
  <History host={place} onclose={() => (sheet = undefined)} onopen={open} />
{:else if sheet === 'palette'}
  <Palette {commands} onclose={() => { if (sheet === 'palette') sheet = undefined }} onopen={open} />
{/if}

{#if moving.sheet}<Move />{/if}
<Moving />
<CloseDialog onclosed={(id) => { if (id === current) open('') }} onopen={open} />
<ContextMenu {current} />

<div class="toasts" role="status">
  {#if account.out}
    <div class="toast"><span>You are signed out. Copy what you have not sent yet.</span><button class="plain" onclick={() => account.signIn()}>Sign in</button></div>
  {/if}
  {#each toasts as t (t.id)}
    <div class="toast" transition:fly={{ y: 24, duration: motion(220) }}>
      <span>{t.text}</span>
      {#if t.action}
        <button class="plain" onclick={() => { t.action?.run(); dismiss(t.id) }}>{t.action.label}</button>
      {/if}
    </div>
  {/each}
</div>

<style>
  /* The light in the room is the state of the conversation one reads */
  .app {
    --glow: color-mix(in oklab, var(--state, var(--link)) 30%, transparent);
    display: grid; grid-template-columns: var(--list) minmax(0, 1fr); gap: 0.75rem; height: 100dvh;
    /* An installed page reaches under the system's bars */
    padding: max(0.75rem, env(safe-area-inset-top)) max(0.75rem, env(safe-area-inset-right)) max(0.75rem, env(safe-area-inset-bottom)) max(0.75rem, env(safe-area-inset-left));
    background:
      radial-gradient(60rem 40rem at 100% -10%, var(--glow), transparent 70%),
      radial-gradient(45rem 35rem at -10% 110%, color-mix(in oklab, var(--link) 20%, transparent), transparent 70%);
    transition: --glow 1.2s;
  }
  main { min-width: 0; min-height: 0; overflow: hidden; border: 1px solid var(--edge); border-radius: 22px; background: var(--pane); box-shadow: var(--shadow); view-transition-name: talk; }
  .toasts { position: fixed; bottom: 1.5rem; left: 50%; z-index: 2; display: grid; gap: 0.5rem; width: max-content; max-width: calc(100vw - 2rem); translate: -50% 0; }
  .toast { display: flex; align-items: center; justify-content: space-between; gap: 0.75rem; padding: 0.4rem 0.5rem 0.4rem 1.25rem; min-height: 3.25rem; border: 1px solid var(--edge); border-radius: 999px; background: var(--raised); box-shadow: var(--shadow); overflow-wrap: anywhere; }
  .toast span { padding-right: 0.75rem; }
  .toast button { border-radius: 999px; color: var(--link); font-weight: 650; white-space: nowrap; }
  @media (max-width: 50rem) {
    .app { grid-template-columns: minmax(0, 1fr); gap: 0; padding: env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left); }
    main { border: 0; border-radius: 0; }
    .app:not(.reading) main, .app.reading > :global(nav) { display: none; }
    .toasts { bottom: calc(6rem + env(safe-area-inset-bottom)); }
  }
</style>
