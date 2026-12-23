<script lang="ts">
  import { ArrowDown, ArrowUp, Bell, BellOff, History as Clock, Network, Palette as Paint, Plus, SunMoon } from '@lucide/svelte'
  import { onMount, tick } from 'svelte'
  import { fly } from 'svelte/transition'
  import ConversationView from './ConversationView.svelte'
  import Harness from './Harness.svelte'
  import History from './History.svelte'
  import NewSession from './NewSession.svelte'
  import Palette, { type Command } from './Palette.svelte'
  import SessionList from './SessionList.svelte'
  import { ring, toggleBell } from './lib/bell'
  import { motion, prefs, schemes, setScheme, setTheme, themes } from './lib/prefs.svelte'
  import { grouped, needsYou, sessions } from './lib/sessions.svelte'
  import { dismiss, toast, toasts } from './lib/toasts.svelte'

  const fromHash = () => (location.hash.startsWith('#/s/') ? decodeURIComponent(location.hash.slice(4)) : '')
  const link = (id: string) => (id ? `#/s/${encodeURIComponent(id)}` : '#/')

  let current = $state(fromHash())
  let sheet = $state<'new' | 'history' | 'palette'>()

  function open(id: string) {
    sheet = undefined
    location.hash = link(id)
  }
  function replaced(old: string, now: string) {
    if (current !== old) return
    history.replaceState(null, '', link(now))
    current = now
  }
  function moved() {
    const next = fromHash()
    if (next === current) return
    if (!document.startViewTransition || !motion(1)) current = next
    else document.startViewTransition(() => { current = next; return tick() })
  }
  /** The conversation above or below in the list. */
  function step(by: number) {
    const ids = grouped(sessions.all).flatMap((g) => g.sessions.map((s) => s.id))
    if (ids.length) open(ids[(ids.indexOf(current) + by + ids.length + (current ? 0 : by < 0 ? 1 : 0)) % ids.length]!)
  }
  const after = <T,>(all: readonly T[], one: T) => all[(all.indexOf(one) + 1) % all.length]!
  const bell = async () => toast(await toggleBell())

  let commands = $derived<Command[]>([
    { name: 'New conversation', keys: 'Alt N', icon: Plus, run: () => (sheet = 'new') },
    { name: 'History', hint: 'Reopen a recorded conversation', keys: 'Alt H', icon: Clock, run: () => (sheet = 'history') },
    { name: 'Overview', hint: 'All windows on one board', icon: Network, run: () => open('') },
    { name: 'Next conversation', keys: 'Alt ↓', icon: ArrowDown, run: () => step(1) },
    { name: 'Previous conversation', keys: 'Alt ↑', icon: ArrowUp, run: () => step(-1) },
    { name: prefs.bell ? 'Turn the bell off' : 'Turn the bell on', hint: 'Rings when an agent needs you or is done', icon: prefs.bell ? BellOff : Bell, run: () => void bell() },
    ...themes.filter((t) => t !== prefs.theme).map((t) => ({ name: `Theme: ${t}`, hint: 'Colours', icon: Paint, run: () => setTheme(t) })),
    { name: `Light or dark: ${after(schemes, prefs.scheme)}`, hint: `Now ${prefs.scheme}`, icon: SunMoon, run: () => setScheme(after(schemes, prefs.scheme)) },
  ])

  function onkeydown(event: KeyboardEvent) {
    if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === 'k') {
      event.preventDefault()
      if (!document.querySelector('dialog[open]')) sheet = 'palette'
      return
    }
    if (document.querySelector('dialog[open]')) return
    if (event.altKey && !event.ctrlKey && !event.metaKey) {
      const run = { ArrowDown: () => step(1), ArrowUp: () => step(-1), KeyN: () => (sheet = 'new'), KeyH: () => (sheet = 'history') }[event.code]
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
    void sessions.follow(stop.signal)
    return () => stop.abort()
  })
  $effect(() => ring(sessions.all, current, open))

  let waiting = $derived(sessions.all.filter(needsYou).length)
  let shown = $derived(sessions.find(current))
</script>

<svelte:window onhashchange={moved} {onkeydown} />
<svelte:head><title>{waiting ? `(${waiting}) ` : ''}{shown?.title ?? (sessions.host || 'tmux-harness')}</title></svelte:head>

<div class={["app", shown?.state, { reading: current }]}>
  <SessionList {current} onnew={() => (sheet = 'new')} onhistory={() => (sheet = 'history')} onpalette={() => (sheet = 'palette')} onbell={bell} />
  <main>
    {#if current}
      {#key current}
        <ConversationView id={current} onreplaced={(now) => replaced(current, now)} onclosed={() => open('')} onopen={open} />
      {/key}
    {:else}
      <Harness onnew={() => (sheet = 'new')} />
    {/if}
  </main>
</div>

{#if sheet === 'new'}
  <NewSession onclose={() => (sheet = undefined)} onopen={open} />
{:else if sheet === 'history'}
  <History onclose={() => (sheet = undefined)} onopen={open} />
{:else if sheet === 'palette'}
  <Palette {commands} onclose={() => { if (sheet === 'palette') sheet = undefined }} onopen={open} />
{/if}

<div class="toasts" role="status">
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
    display: grid; grid-template-columns: 22rem minmax(0, 1fr); gap: 0.75rem; height: 100dvh; padding: 0.75rem;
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
    .app { grid-template-columns: minmax(0, 1fr); gap: 0; padding: 0; }
    main { border: 0; border-radius: 0; }
    .app:not(.reading) main, .app.reading > :global(nav) { display: none; }
    .toasts { bottom: 6rem; }
  }
</style>
