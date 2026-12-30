<script lang="ts">
  import { ArrowDown, ArrowLeftRight, SlidersHorizontal, ArrowUp, Bell, BellOff, BellRing, Brain, Cog, Cpu, Download, History as Clock, Keyboard, LogOut, House, Palette as Paint, PanelLeft, PencilLine, Plus, Search, Shield, Smartphone, Square, SquareTerminal, SunMoon, TextCursorInput, LogIn, X } from '@lucide/svelte'
  import CloseButton from './CloseButton.svelte'
  import { onMount, tick, untrack } from 'svelte'
  import { fly } from 'svelte/transition'
  import ResetDialog from './ResetDialog.svelte'
  import CloseDialog from './CloseDialog.svelte'
  import CloseTerminal from './CloseTerminal.svelte'
  import ContextMenu from './ContextMenu.svelte'
  import Settings from './Settings.svelte'
  import ConversationView from './ConversationView.svelte'
  import Drawer from './Drawer.svelte'
  import Harness from './Harness.svelte'
  import Resume from './Resume.svelte'
  import Manage from './Manage.svelte'
  import SendAway from './SendAway.svelte'
  import Moving from './Moving.svelte'
  import NewSession from './NewSession.svelte'
  import Palette, { type Command } from './Palette.svelte'
  import Share from './Share.svelte'
  import SessionList from './SessionList.svelte'
  import Switcher from './Switcher.svelte'
  import TerminalView from './TerminalView.svelte'
  import { account } from './lib/account.svelte'
  import { call, reason } from './lib/api'
  import { ring, toggleBell } from './lib/bell'
  import { push } from './lib/push.svelte'
  import { choices, effortName, modelName } from './lib/controls'
  import { controls } from './lib/controls.svelte'
  import { keepDraft } from './lib/drafts'
  import { offline } from './lib/offline.svelte'
  import { outbox } from './lib/outbox.svelte'
  import { learnAgents } from './lib/start.svelte'
  import { starts } from './lib/starts.svelte'
  import { finding } from './lib/finding.svelte'
  import { nextAsking, othersAsking } from './lib/next'
  import { at, hostOf, split, term, windowId, windowKey } from './lib/hosts'
  import { manage, managing } from './lib/manage.svelte'
  import { phone, touch } from './lib/layout'
  import { folded, motion, prefs, schemes, setScheme, setSlim, setTextSize, setTheme, themeNames, themes } from './lib/prefs.svelte'
  import { pinching } from './lib/pinch'
  import { grouped, needsYou, sessions } from './lib/sessions.svelte'
  import { seen } from './lib/seen.svelte'
  import { native } from './lib/native.svelte'
  import { unfinished } from './lib/unfinished'
  import { recent, remember, shared } from './lib/shared.svelte'
  import { shortPath } from './lib/timeline'
  import { installing, watchClicks } from './lib/pwa.svelte'
  import { app, composer, stopAgent, type Part } from './lib/menus'
  import { after as afterClosing, closing } from './lib/closing.svelte'
  import SizeHint from './SizeHint.svelte'
  import { showTextSize } from './lib/sizing.svelte'
  import { swipeToast } from './lib/swipetoast'
  import { dismiss, toast, toasts } from './lib/toasts.svelte'
  import { hops } from './lib/hop.svelte'
  import { closeOutside } from './lib/outside'
  import { shelf, ShelfIcon, shelve } from './lib/shelf.svelte'
  import { passage } from './lib/passage'
  import { readline } from './lib/readline'
  import { lift } from './lib/lift'
  import type { Side, SideAction } from './lib/sides'
  import { swipe } from './lib/swipe'
  import { windows } from './lib/windows.svelte'
  import type { Recorded } from './lib/types'

  const fromHash = () => (location.hash.startsWith('#/s/') ? decodeURIComponent(location.hash.slice(4)) : '')
  const link = (id: string) => (id ? `#/s/${encodeURIComponent(id)}` : '#/')

  const terminalFromHash = () => /^#\/t\/((?:[\w.-]+\/)?\d+)$/.exec(location.hash)?.[1] ?? ''

  let current = $state(fromHash())
  /** The tmux window whose terminal is open, as in `windowKey`. */
  let terminal = $state(terminalFromHash())
  /** The host of what is open: where new things go. */
  let here = $derived(sessions.near(hostOf(current || terminal)))
  /** The host the open sheet starts with. */
  let place = $state('')
  /** The one host whose recorded conversations Resume lists; undefined: all. */
  let only = $state<string>()
  let withAgent = $state('')
  let portion = $state<Part>()
  let sheet = $state<'new' | 'history' | 'palette' | 'keys' | 'settings'>()
  /** The sidebar on a phone. */
  let drawer = $state(false)
  /** The conversations in a sheet from below, on a phone. */
  let switcher = $state(false)
  let below = $state<Switcher>()
  const lifting = lift({ way: 'up', on: () => phone.current && prefs.swipeUp, move: (far) => below?.pull(far), end: (done) => below?.letGo(done) })
  $effect(() => { void [current, terminal]; drawer = switcher = false })
  let side = $state<Drawer>()
  const opens = (target: Element) => phone.current && !drawer && !target.closest('dialog, textarea, [contenteditable], .below')
  const pulling = { move: (dx: number) => side?.pull(dx), end: (by: number) => side?.letGo(by === -1) }
  /** On a phone an L from the left edge opens it, which Android does not take for Back. */
  const opening = swipe({ ...pulling, on: opens, corner: true })
  /** Any swipe to the right as well, but in a conversation that goes to the one before. Held first, a finger means something else. */
  const openingToo = swipe({ ...pulling, on: (target) => opens(target) && !current, within: 350 })

  $effect(() => native.edge(phone.current && !drawer))
  $effect(() => native.awake(!!terminal))
  $effect(() => native.waiting(outbox.entries.length))

  /** `agent`: for a new conversation; `part`: of the settings. */
  function start(what: 'new' | 'history' | 'settings', on?: string, agent = '', part?: Part) {
    portion = part
    place = on ?? here
    only = on
    withAgent = agent
    said = undefined
    drawer = false
    sheet = what
  }
  /** The recorded conversation that Resume starts with, and the search that found it. */
  let said = $state.raw<{ query: string; item: Recorded }>()
  /** Where a search through the messages found something: in an open conversation, or in one to resume. */
  function openSaid(host: string, query: string, item: Recorded) {
    if (item.session) {
      const id = at(host, item.session)
      finding.asked = { id, text: query }
      return open(id)
    }
    start('history')
    said = { query, item: { ...item, host } }
  }
  function open(id: string) {
    sheet = undefined
    location.hash = link(id)
  }
  afterClosing.closed = (id) => { if (id === current) open('') }
  afterClosing.opened = open
  afterClosing.left = () => open('')
  function openTerminal(id: string) {
    sheet = undefined
    location.hash = `#/t/${windowKey(id)}`
  }
  /** Whether it opened. `where`: of the sheet, which asks for more than the button does. */
  async function newTerminal(on = here, where: { session?: string; cwd?: string } = {}) {
    const shown = [windows.find(terminal)?.session, sessions.find(current)?.tmuxSession]
    const others = [...windows.all.map((w) => w.session), ...sessions.all.map((s) => s.tmuxSession)]
    const session = where.session || [...shown, ...others].find((s) => s && hostOf(s) === on)
    if (!session) return void toast('tmux is not running')
    try {
      const { id } = await call<{ id: string }>('POST', term(on, 'windows'), { session: split(session)[1], cwd: where.cwd })
      await windows.refresh()
      openTerminal(at(on, id))
      return true
    } catch (error) {
      toast(`Couldn't open terminal: ${reason(error)}`)
    }
  }
  function replaced(old: string, now: string) {
    keepDraft(old, now)
    outbox.moved(old, now)
    if (current !== old) return
    history.replaceState(history.state, '', link(now))
    current = headed.current = now
  }
  /** The open terminal went to another window of its session. */
  function turned(key: string) {
    if (!terminal || headed.terminal !== terminal) return
    history.replaceState(history.state, '', `#/t/${key}`)
    terminal = headed.terminal = key
  }
  /** From the conversation to its terminal and back. */
  function flip() {
    const s = current ? sessions.find(current) : sessions.all.find((s) => s.windowId === windowId(terminal))
    if (!s?.windowId) return
    // In place, and with what is known of the entry before
    history.replaceState(history.state, '', current ? `#/t/${windowKey(s.windowId)}` : link(s.id))
    moved()
  }
  /** The shortcuts of the installed app's icon. */
  function shortcut() {
    const what = { '#/new': 'new', '#/history': 'history' }[location.hash] as 'new' | 'history' | undefined
    if (!what) return
    history.replaceState(null, '', link(''))
    start(what)
  }
  /** Each history entry remembers which one was before it, so that Back can tell whether that was the list. */
  function mark(before: string | null) {
    if (history.state?.before === undefined) history.replaceState({ before }, '')
  }
  /** The page's own way back to the list, which leaves the system's Back a way forward to here. */
  function back(event: MouseEvent) {
    if (event.defaultPrevented || event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return
    if (!(current || terminal) || !(event.target as Element).closest?.('a.home')) return
    event.preventDefault()
    // An open panel has an entry of its own on top
    if (['', '#/'].includes(history.state?.before)) history.go(history.state.panel ? -2 : -1)
    else location.replace('#/')
  }
  /** Where the view is going; a view transition shows it a frame later. */
  let headed = { current: fromHash(), terminal: terminalFromHash() }
  function moved(event?: HashChangeEvent) {
    if (event) mark(new URL(event.oldURL).hash)
    shortcut()
    const next = fromHash()
    const nextTerminal = terminalFromHash()
    // Not against what is shown: back again before that frame (Close, then Reopen) would keep the closed view
    if (next === headed.current && nextTerminal === headed.terminal) return
    headed = { current: next, terminal: nextTerminal }
    turn = 0
    const order = grouped(sessions.all).flatMap((g) => g.sessions.map((s) => s.id))
    const shows = (id: string, key: string) => id || (key && (sessions.all.find((s) => s.windowId === windowId(key))?.id ?? key))
    document.documentElement.dataset.go = passage(shows(current, terminal), shows(next, nextTerminal), order)
    const show = () => { current = next; terminal = nextTerminal; return tick() }
    if (!document.startViewTransition || !motion(1)) void show()
    // One that is skipped or times out still shows the new view; only its animation is lost
    else document.startViewTransition(show).ready.catch(() => {})
  }
  /** The conversation above or below in the list. */
  function step(by: number) {
    const to = beside(by)
    if (to) open(to.id)
  }
  function beside(by: number) {
    const all = grouped(sessions.all).flatMap((g) => g.sessions)
    const at = all.findIndex((s) => s.id === current)
    const to = all.length ? all[(at + by + all.length + (current ? 0 : by < 0 ? 1 : 0)) % all.length] : undefined
    return to?.id === current ? undefined : to
  }
  /** The conversation that is open, also as its terminal. */
  let reading = $derived(current || sessions.all.find((s) => terminal && s.windowId === windowId(terminal))?.id || '')
  let nextOne = $derived(nextAsking(sessions.all, reading))
  /** The side the open conversation came in from. */
  let turn = $state(0)
  /** By a swipe: in place, so that Back is still the way to the list. */
  function swiped(by: number) {
    const to = beside(by)
    if (!to) return
    history.replaceState(history.state, '', link(to.id))
    // Not faded: the browser takes no touches during a view transition, and the next swipe may follow at once
    turn = by
    headed = { current: to.id, terminal: '' }
    current = to.id
  }
  function sided(action: SideAction, side: Side) {
    if (action === 'list') {
      if (phone.current) drawer = true
      else open('')
    } else if (action === 'terminal') void flip()
    else if (action === 'new') start('new')
    else if (action === 'app') native.swiped(side)
  }
  const after = <T,>(all: readonly T[], one: T) => all[(all.indexOf(one) + 1) % all.length]!
  const bell = async () => toast(await toggleBell())
  Object.assign(app, { start, newTerminal: (on?: string) => { drawer = false; void newTerminal(on) }, bell, sidebar: () => (drawer = true) })

  function managed(): Command[] {
    const s = sessions.find(current)
    return s ? [
      { name: 'Manage conversation', hint: 'Statistics, move, close', icon: SlidersHorizontal, run: () => manage(s) },
      { name: 'Rename conversation', icon: TextCursorInput, run: () => manage(s, 'name') },
      ...(s.windowId ? [{ name: sessions.several ? 'Move to another host or tmux session' : 'Move to another tmux session', icon: ArrowLeftRight, run: () => manage(s, 'move') }] : []),
    ] : []
  }

  /** Model, effort and mode of the conversation that is open. */
  function settings(): Command[] {
    const s = sessions.find(current)
    if (!s) return []
    const can = choices(s.agent)
    return [
      ...(can.model ? [{ name: 'Switch model', hint: s.model ? `Current: ${modelName(s.model, s.effort)}` : '', icon: Cpu, run: () => (controls.picking = { id: s.id, what: 'model' }) }] : []),
      ...(can.effort ? [{ name: 'Switch reasoning effort', hint: s.effort ? `Current: ${effortName(s.effort)}` : '', icon: Brain, run: () => (controls.picking = { id: s.id, what: 'effort' }) }] : []),
      ...can.modes.filter((m) => m.id !== s.permissionMode).map((m) => ({ name: `Permission mode: ${m.label}`, hint: m.hint, icon: Shield, run: () => void controls.to(s, 'mode', m.id) })),
    ]
  }

  const prompt = () => document.querySelector<HTMLElement>('footer .prompt-field, .start textarea')
  /** What one does to the conversation that is open. */
  function actions(): Command[] {
    const s = sessions.find(current)
    if (!s) return []
    return [
      ...(s.state === 'working' ? [{ name: 'Stop agent', hint: 'Interrupt the current turn', icon: Square, run: () => void stopAgent(s) }] : []),
      { name: 'Find in conversation', keys: 'Ctrl F', icon: Search, run: () => (finding.asked = { id: s.id, text: '' }) },
      { name: 'Write a prompt', keys: '/', icon: PencilLine, run: () => prompt()?.focus() },
      ...(shelf.knows(s.host) ? [{ name: 'Shelve conversation', hint: 'Close the window, keep it for later', icon: ShelfIcon, run: () => shelve(s) }] : []),
      { name: 'Close conversation', hint: 'End the agent', icon: X, run: () => (closing.asked = { id: s.id, phase: s.state }) },
    ]
  }
  /** On a touch screen there is no sidebar to fold, and the list is a tap away. */
  const keyed = (commands: Command[]) => (touch() ? [] : commands)

  let commands = $derived<Command[]>([
    ...(nextOne ? [{ name: 'Next conversation that needs input', hint: `${othersAsking(sessions.all, reading).length} waiting, next: ${nextOne.title || nextOne.windowName}`, keys: 'Alt J', icon: BellRing, run: () => open(nextOne!.id) }] : []),
    ...actions(),
    ...settings(),
    ...managed(),
    ...(terminal && !reading && windows.find(terminal) ? [{ name: 'Close terminal', hint: 'Ends running commands', icon: X, run: () => (closing.terminal = windowId(terminal)) }] : []),
    ...(sessions.find(current)?.windowId ? [{ name: 'Show terminal', keys: 'Alt T', icon: SquareTerminal, run: flip }] : []),
    { name: 'New conversation', keys: 'Alt N', icon: Plus, run: () => start('new') },
    { name: 'New terminal', hint: 'A shell in a new tmux window', icon: SquareTerminal, run: () => void newTerminal() },
    ...sessions.hosts.filter((h) => h.name !== here && h.link === 'live').map((h) => ({ name: `New terminal on ${h.label}`, icon: SquareTerminal, run: () => void newTerminal(h.name) })),
    { name: 'Resume conversation', hint: 'Search past conversations', keys: 'Alt H', icon: Clock, run: () => start('history') },
    ...keyed([{ name: folded() ? 'Expand sidebar' : 'Collapse sidebar', keys: 'Alt B', icon: PanelLeft, run: () => void setSlim(!prefs.slim) }]),
    { name: 'Overview', hint: 'All agents at a glance', icon: House, run: () => open('') },
    ...(account.user ? [{ name: 'Sign out', hint: `${account.user}, in this browser`, icon: LogOut, run: () => void account.signOut() }] : []),
    ...shelf.all.map((s) => ({ name: `Unshelve: ${s.title}`, hint: `${s.label ?? s.agent} in ${shortPath(s.cwd)}${sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}`, key: `shelf:${s.id}`, icon: ShelfIcon, run: () => void shelf.resume(s.id) })),
    ...windows.all.map((w) => ({ name: `Terminal: ${w.name}`, hint: `${w.sessionName}:${w.index} in ${shortPath(w.cwd)}${sessions.several ? ` on ${sessions.on(w.host)?.label}` : ''}`, key: w.id, program: w.command, icon: SquareTerminal, run: () => openTerminal(w.id) })),
    ...keyed([
      { name: 'Next conversation', keys: 'Alt ↓', icon: ArrowDown, run: () => step(1) },
      { name: 'Previous conversation', keys: 'Alt ↑', icon: ArrowUp, run: () => step(-1) },
    ]),
    { name: 'Keyboard shortcuts', keys: '?', icon: Keyboard, run: () => (sheet = 'keys') },
    ...(installing.prompt ? [{ name: 'Install app', hint: 'Opens in its own window', icon: Download, run: () => void installing.ask() }] : []),
    { name: prefs.bell ? 'Turn off notifications' : 'Turn on notifications', hint: 'When agents need input or finish', icon: prefs.bell ? BellOff : Bell, run: () => void bell() },
    { name: 'Settings', hint: 'Appearance, gestures, notifications', icon: Cog, run: () => start('settings') },
    ...(native.options ? [{ name: 'App settings', hint: 'Notifications, lock, sharing', icon: Smartphone, run: () => native.settings() }] : []),
    ...themes.filter((t) => t !== prefs.theme).map((t) => ({ name: `Theme: ${themeNames[t]}`, hint: 'Appearance', icon: Paint, run: () => setTheme(t) })),
    { name: `Color scheme: ${after(schemes, prefs.scheme)}`, hint: `Current: ${prefs.scheme}`, icon: SunMoon, run: () => setScheme(after(schemes, prefs.scheme)) },
  ])

  /** The next conversation that needs you; else the question open in this one. */
  function waitsForMe() {
    if (nextOne) open(nextOne.id)
    else document.querySelector<HTMLElement>('[data-question] :is(button, input):not(:disabled)')?.focus()
  }
  function onkeydown(event: KeyboardEvent) {
    // Keys in a terminal are the terminal's
    if ((event.target as Element).closest?.('.xterm')) return
    if (readline(event)) return
    if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === 'k') {
      event.preventDefault()
      if (!document.querySelector('dialog[open]')) sheet = 'palette'
      return
    }
    if (document.querySelector('dialog[open]')) return
    if (event.altKey && !event.ctrlKey && !event.metaKey) {
      const run = { ArrowDown: () => step(1), ArrowUp: () => step(-1), KeyN: () => start('new'), KeyH: () => start('history'), KeyB: () => void setSlim(!prefs.slim), KeyT: flip, KeyJ: waitsForMe }[event.code]
      if (!run) return
      event.preventDefault()
      run()
    } else if (!(event.target as Element).closest?.('input, textarea, select, [contenteditable]') && !event.ctrlKey && !event.metaKey) {
      if (event.key === '?') {
        event.preventDefault()
        sheet = 'keys'
      } else if (event.key === '/' && prompt()) {
        event.preventDefault()
        prompt()!.focus()
      }
    }
  }
  const shortcuts = [
    ['Ctrl K', 'Search'], ['Ctrl Shift Space', 'Search from a terminal'], ['Alt ↑ ↓', 'Previous or next conversation'], ['↑ ↓', 'Move through the list'], ['Alt J', 'Next conversation that needs input'], ['Alt M', 'Send now, without waiting for the turn to end'], ['↑', 'Edit queued prompt, if the prompt is empty'], ['Alt T', 'Chat or terminal'], ['Ctrl F', 'Find in conversation'],
    ['Alt N', 'New conversation'], ['Alt H', 'Resume conversation'], ['Alt B', 'Toggle sidebar'], ['/', 'Focus the prompt'], ['Alt V', 'Paste image'], ['Alt U', 'Attach files'], ['Ctrl U', 'Delete to start of line'], ['Ctrl J', 'New line'], ['Alt Q', 'Quote selection'], ['Esc', 'Leave empty prompt'], ['1 to 9', 'Choose an answer'], ['M', 'Manage the focused conversation'],
    ['Ctrl Enter', 'Start new conversation'], ['?', 'Keyboard shortcuts'],
  ]

  onMount(() => {
    const stop = new AbortController()
    closeOutside(stop.signal)
    stop.signal.addEventListener('abort', pinching(() => prefs.textSize, setTextSize, showTextSize))
    sessions.onReplaced = replaced
    sessions.follow(stop.signal)
    hops.onArrived = (old, now) => {
      // Somebody answered its question there and looks at it already
      const left = localStorage.getItem(`draft:${old}`)
      if (current === now && left && composer.put) {
        localStorage.removeItem(`draft:${old}`)
        composer.put(left)
      }
      replaced(old, now)
    }
    void hops.follow()
    watchClicks(open)
    mark(null)
    shortcut()
    void shared.look()
    native.opens = (id) => {
      // Over the one that is wanted and shown already, too
      drawer = switcher = false
      if (id) void open(id)
      else start('new')
    }
    native.busy = unfinished
    native.menu = () => (drawer = phone.current)
    native.start(shared)
    const wake = () => { if (!document.hidden) void outbox.load().then(() => outbox.wake()) }
    wake()
    addEventListener('online', wake, { signal: stop.signal })
    document.addEventListener('visibilitychange', wake, { signal: stop.signal })
    return () => stop.abort()
  })
  // Somebody else moves one, or did before this page was loaded
  $effect(() => { if (sessions.all.some((s) => s.moving) || shelf.all.some((s) => s.moving)) void hops.follow() })
  void account.check()
  if (prefs.bell) void push.join()

  // Windows come and go with conversations, and while one looks elsewhere
  let held = $derived([...sessions.all.map((s) => `${s.windowId} ${s.tmuxSession} ${s.windowIndex}`), ...sessions.hosts.map((h) => h.link)].join())
  $effect(() => { void [held, terminal, sheet === 'palette']; void windows.refresh() })

  // The views tell of themselves; what takes longer than this has words of its own for it
  $effect(() => { if (account.out || (!current && !terminal && (sessions.all.length || sessions.link !== 'connecting'))) native.drawn() })
  onMount(() => {
    const late = setTimeout(() => native.drawn(), 8000)
    return () => clearTimeout(late)
  })
  $effect(() => { if (current) remember(current) })
  // For the Android app, once the conversations are known
  $effect(() => {
    void current
    if (!native.options || !sessions.all.length) return
    const latest = recent().map((id) => sessions.find(id)).filter((s) => !!s)
    const all = [...new Set([...latest, ...grouped(sessions.all).flatMap((g) => g.sessions)])]
    native.talks(all.slice(0, 4).map((s) => ({ id: s.id, title: (s.title || s.windowName).slice(0, 80) })))
  })
  // Its terminal shows as well what is new in it
  $effect(() => {
    const s = current ? sessions.find(current) : terminal ? sessions.all.find((s) => s.windowId === windowId(terminal)) : undefined
    const look = () => { if (s && !document.hidden) seen.look(s) }
    untrack(look)
    document.addEventListener('visibilitychange', look)
    return () => document.removeEventListener('visibilitychange', look)
  })
  // What was kept from the last time is no news, and neither is what differs from it
  $effect(() => ring(sessions.all.filter((s) => sessions.on(s.host)?.link === 'live'), current, open))
  $effect(() => { void outbox.due; untrack(() => outbox.wake()) })
  $effect(() => { void sessions.hosts.map((h) => h.link).join(); untrack(() => void learnAgents()) })
  $effect(() => { void starts.due; untrack(() => starts.wake()) })
  $effect(() => { const all = sessions.all; untrack(() => controls.follow(all)) })
  $effect(() => { void [sessions.all, sessions.hosts.map((h) => h.link)]; offline.look() })
  $effect(() => void document.documentElement.toggleAttribute('data-phone', phone.current))
  // A tablet's default follows its width
  $effect(() => void document.documentElement.toggleAttribute('data-slim', prefs.slim))

  let waiting = $derived(sessions.all.filter(needsYou).length)
  // On the icon of the installed app
  $effect(() => void navigator.setAppBadge?.(waiting).catch(() => {}))
  let shown = $derived(sessions.find(current))
  let title = $derived(shown?.title ?? windows.find(terminal)?.name ?? (sessions.host || 'tmux-harness'))
</script>

<svelte:window onhashchange={moved} {onkeydown} onclick={back} onfocus={() => void windows.refresh()} />
<svelte:head><title>{waiting ? `(${waiting}) ` : ''}{title}</title></svelte:head>

{#snippet home()}
  <Harness onopen={open} onnew={(host, agent) => start('new', host, agent)} />
{/snippet}
{#snippet notices()}
<SizeHint />
<div class="toasts" role="status">
  {#if account.out}
    <div class="toast"><span>Signed out. Copy any unsent text first.</span><button class="plain" onclick={() => account.signIn()}><LogIn />Sign in</button></div>
  {/if}
  {#each toasts as t (t.id)}
    <div class="toast" transition:fly={{ y: 24, duration: motion(220) }} {@attach swipeToast(() => dismiss(t.id))}>
      <span>{t.text}</span>
      {#if t.action}
        <button class="plain" onclick={() => { t.action?.run(); dismiss(t.id) }}>{#if t.action.icon}<t.action.icon />{/if}{t.action.label}</button>
      {/if}
    </div>
  {/each}
</div>
{/snippet}
{#snippet list(inside: boolean)}
  <SessionList {current} {terminal} drawer={inside} onnew={() => start('new')} onhistory={() => start('history')} onpalette={() => { drawer = false; sheet = 'palette' }} onbell={bell} />
{/snippet}

<div class={["app", shown?.state, { reading: current || terminal }]} {@attach opening} {@attach openingToo}>
  {#if phone.current}
    {@render home()}
    <Drawer bind:this={side} bind:open={drawer}>
      {@render list(true)}
      <!-- Nothing outside of a dialog can be pressed, as Reopen has to be -->
      {#if drawer}{@render notices()}{/if}
    </Drawer>
  {:else}
    {@render list(false)}
  {/if}
  <main>
    {#if current}
      {#key current}
        <ConversationView {turn} {lifting} neighbour={beside} onstep={swiped} onside={sided} id={current} onreplaced={(now) => replaced(current, now)} />
      {/key}
    {:else if terminal}
      <TerminalView window={terminal} onturned={turned} onswitch={flip} onpalette={() => (sheet = 'palette')} />
    {:else if !phone.current}
      {@render home()}
    {/if}
  </main>
</div>

{#if sheet === 'new'}
  <NewSession host={place} agent={withAgent} onclose={() => (sheet = undefined)} onopen={open} onterminal={newTerminal} onresume={() => start('history')} />
{:else if sheet === 'history'}
  <Resume host={only} {said} onclose={() => (sheet = undefined)} onopen={open} />
{:else if sheet === 'settings'}
  <Settings part={portion} onclose={() => { if (sheet === 'settings') sheet = undefined }} />
{:else if sheet === 'palette'}
  <Palette {commands} onclose={() => { if (sheet === 'palette') sheet = undefined }} onopen={open} onsaid={openSaid} />
{:else if sheet === 'keys'}
  <dialog class="window keys" aria-label="Keyboard shortcuts" {@attach (box) => box.showModal()} onclose={() => { if (sheet === 'keys') sheet = undefined }}>
    <div class="head"><h2>Keyboard shortcuts</h2></div>
    <div class="all">
      <dl>{#each shortcuts as [keys, what] (keys)}<dt><kbd>{keys}</kbd></dt><dd>{what}</dd>{/each}</dl>
    </div>
    <CloseButton />
  </dialog>
{/if}

{#if shared.waiting}<Share onopen={open} />{/if}
{#if managing.asked}<Manage />{/if}
{#if managing.away}<SendAway />{/if}
<Moving />
<CloseDialog />
<CloseTerminal />
<ResetDialog />
<ContextMenu {current} />

{#if phone.current}
  <Switcher bind:this={below} bind:open={switcher} {current} onnew={() => start('new')}>{@render notices()}</Switcher>
{/if}
{#if !drawer && !switcher}{@render notices()}{/if}

<style>
  /* The light in the room is the state of the conversation one reads */
  .app {
    --glow: color-mix(in oklab, var(--state, var(--link)) 30%, transparent);
    display: grid; grid-template-columns: var(--list) minmax(0, 1fr); height: 100dvh;
    /* An installed page reaches under the system's bars */
    padding: env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left);
    /* Behind the bars there is the page's colour, as beside them, and no light */
    --bar: linear-gradient(var(--page) 0 0) no-repeat;
    background:
      var(--bar) top / 100% env(safe-area-inset-top), var(--bar) bottom / 100% env(safe-area-inset-bottom),
      var(--bar) left / env(safe-area-inset-left) 100%, var(--bar) right / env(safe-area-inset-right) 100%,
      radial-gradient(60rem 40rem at 100% -10%, var(--glow), transparent 70%),
      radial-gradient(45rem 35rem at -10% 110%, color-mix(in oklab, var(--link) 20%, transparent), transparent 70%);
    transition: --glow 1.2s;
  }
  main { min-width: 0; min-height: 0; overflow: hidden; background: var(--pane); view-transition-name: talk; }
  .toasts { position: fixed; bottom: var(--below, 1.5rem); left: var(--middle, 50%); z-index: 2; display: grid; gap: 0.5rem; width: max-content; max-width: calc(100vw - 2rem); translate: -50% 0; }
  .toast { display: flex; align-items: center; justify-content: space-between; gap: 0.75rem; padding: 0.4rem 0.5rem 0.4rem 1.25rem; min-height: 3.25rem; border: 1px solid var(--edge); border-radius: 999px; background: var(--raised); box-shadow: var(--shadow); overflow-wrap: anywhere; }
  .toast span { padding-right: 0.75rem; }
  .toast button { border-radius: 999px; color: var(--link); font-weight: 650; white-space: nowrap; }
  .keys { width: min(28rem, calc(100vw - 2rem)); }
  .keys[open] { display: flex; flex-direction: column; overflow: hidden; }
  .keys .all { min-height: 0; outline: none; margin-inline: -1.25rem; padding-inline: 1.25rem; overflow-y: auto; }
  .keys dl { display: grid; grid-template-columns: auto 1fr; gap: 0.4rem 1rem; margin: 0; }
  .keys dd { margin: 0; }
  :global(:root[data-phone]) .app { grid-template-columns: minmax(0, 1fr); }
  :global(:root[data-phone]) .app:not(.reading) main, :global(:root[data-phone]) .app.reading > :global(nav) { display: none; }
  /* Of the glow, only what is behind the system's bars would show around a conversation: those go with it instead */
  :global(:root[data-phone]) .app.reading { background: var(--page); }
  /* The start page's header and bar take the safe area themselves */
  :global(:root[data-phone]) .app:not(.reading) { padding-block: 0; }
  :global(:root[data-phone]) .toasts { bottom: var(--below, calc(6rem + env(safe-area-inset-bottom))); }
  /* Above the bar, which is all there is below the start page */
  :global(:root[data-phone]) .app:not(.reading) ~ .toasts { bottom: var(--below, calc(5rem + env(safe-area-inset-bottom))); }
</style>
