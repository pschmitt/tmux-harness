<!-- All one can do to a conversation, and what there is to know about it. -->
<script lang="ts">
  import { AppWindow, ArrowLeft, BookmarkCheck, ChevronDown, Folder, Pencil, Pin, PinOff, Square, SquareTerminal, X, Check, Undo2 } from '@lucide/svelte'
  import CloseButton from './CloseButton.svelte'
  import { onMount } from 'svelte'
  import AgentMark from './AgentMark.svelte'
  import Meters from './Meters.svelte'
  import Move from './Move.svelte'
  import StateIcon from './StateIcon.svelte'
  import { call, session as path } from './lib/api'
  import { closing } from './lib/closing.svelte'
  import { keep, keeping } from './lib/keep.svelte'
  import { shelf, ShelfIcon, shelve } from './lib/shelf.svelte'
  import { account, choices, contextPercent, count, effortName, modeLabel, modelName } from './lib/controls'
  import { controls } from './lib/controls.svelte'
  import { copyText } from './lib/copy'
  import { windowKey, windowPlace } from './lib/hosts'
  import { label } from './lib/label.svelte'
  import { managing } from './lib/manage.svelte'
  import { stopAgent } from './lib/menus'
  import { sessions, stateLabel } from './lib/sessions.svelte'
  import { lasting, shortPath } from './lib/timeline'
  import type { Page } from './lib/types'
  import { level, meters } from './lib/usage'
  import { usage } from './lib/usage.svelte'

  let box: HTMLDialogElement
  const { id, first } = managing.asked!
  let moving = $state(first === 'move')
  /** The other computer is being chosen, which has a way back of its own. */
  let away = $state(false)
  let s = $derived(sessions.find(id))
  // Closed or moved meanwhile
  $effect(() => { if (!s) box.close() })

  let named = $derived(s?.title || s?.windowName || '')
  /** The new name while it is typed; else the name is only shown. */
  let typed = $state<string>()
  let busy = $state(false)
  async function save(title: string) {
    if (!s || busy) return
    if (title === named) return void (typed = undefined)
    busy = true
    if (await label(s, { title })) typed = undefined
    busy = false
  }
  const ready = (node: HTMLInputElement) => { node.focus(); node.select() }

  let can = $derived(choices(s?.agent ?? ''))
  let percent = $derived(contextPercent(s?.tokens))
  /** Of its account. They matter more than the context, which is then a number like the others. */
  let limits = $derived.by(() => {
    const of = s && usage.of(s.host, account(s))
    return of && meters(of).length ? of : undefined
  })
  let running = $derived(s?.tasks?.filter((t) => t.status === 'running').length ?? 0)
  let now = $state(Date.now())
  let begun = $state.raw<{ at?: string; entries?: number }>({})
  let facts = $derived.by(() => {
    const all: { what: string; value: string; title?: string; state?: string }[] = []
    const { total, cost, context } = s?.tokens ?? {}
    if (limits && percent !== undefined) all.push({ what: 'Context', value: `${percent}%`, state: level(percent), title: context !== undefined && s?.tokens?.window ? `${count(context)} of ${count(s.tokens.window)} tokens` : 'In use' })
    if (cost !== undefined) all.push({ what: 'Cost', value: `$${cost.toFixed(2)}` })
    if (total) all.push({ what: 'Tokens', value: count(total), title: 'Used by the whole conversation' })
    else if (percent === undefined && context !== undefined) all.push({ what: 'Context', value: count(context), title: 'Tokens' })
    if (begun.entries) all.push({ what: 'Steps', value: begun.entries.toLocaleString(), title: 'Messages, and what the agent did' })
    if (begun.at) {
      const at = new Date(begun.at)
      const today = at.toDateString() === new Date().toDateString()
      all.push({ what: 'Started', value: at.toLocaleString([], today ? { hour: '2-digit', minute: '2-digit' } : { day: 'numeric', month: 'short' }), title: at.toLocaleString() })
    }
    return all
  })

  onMount(() => {
    box.showModal()
    // Not on the close button, which would be ringed
    if (first === 'name') typed = named
    else box.focus()
    // The oldest entry alone, and how many there are
    call<Page & { total?: number }>('GET', `${path(id)}/messages?limit=1&before=1&compact=1&maxBody=0`)
      .then(({ items, total }) => (begun = { at: items[0]?.timestamp, entries: total }), () => {})
    const timer = setInterval(() => (now = Date.now()), 1000)
    return () => clearInterval(timer)
  })

  function terminal() {
    location.hash = `#/t/${windowKey(s!.windowId!)}`
    box.close()
  }
</script>

<dialog class="window" bind:this={box} onclose={() => (managing.asked = undefined)} aria-label="Manage conversation">
  {#if s}
  <div class="sheet">
    <header class="head">
      {#if moving && !away}<button class="plain icon" aria-label="Back" onclick={() => (moving = false)}><ArrowLeft /></button>{:else}<AgentMark agent={s.agent} color={s.color} />{/if}
      {#if typed !== undefined && !moving}
        <!-- Escape leaves the name, not the dialog -->
        <input form="rename" type="text" aria-label="Name" maxlength="200" autocomplete="off" bind:value={typed} {@attach ready} onkeydown={(e) => { if (e.key === 'Escape') { e.preventDefault(); typed = undefined; box.focus() } }} />
      {:else}
        <div class="about">
          <h2>{moving ? `Move “${named}”` : named}{#if !moving}<button class="plain" aria-label="Rename" title="Rename" onclick={() => (typed = named)}><Pencil /></button>{/if}</h2>
          {#if !moving}<p class={s.state ?? 'idle'}><StateIcon state={s.state} label="" />{stateLabel[s.state ?? 'idle']}{s.since ? ` for ${lasting(now / 1000 - s.since)}` : ''}{#if running}<span title="Running in the background">+ {running} {running === 1 ? 'task' : 'tasks'}</span>{/if}</p>{/if}
        </div>
      {/if}
    </header>
    {#if moving}
      <Move session={s} bind:away ondone={() => box.close()} />
    {:else}
      {#if typed !== undefined}
        <form id="rename" onsubmit={(e) => { e.preventDefault(); if (typed?.trim()) void save(typed.trim()) }}>
          <div>
            {#if s.renamed}<button type="button" class="plain own" disabled={busy} onclick={() => save('')}><Undo2 />Use the agent's title</button>{/if}
            <button type="button" onclick={() => (typed = undefined)}><X />Cancel</button>
            <button class="primary" disabled={busy || !typed.trim()}><Check />Save</button>
          </div>
        </form>
      {/if}

      {#if limits || percent !== undefined || facts.length}
        <section aria-label="Statistics">
          {#if limits}
            <div class="limits" role="group" aria-label="Usage limits"><Meters usage={limits} host={s.host} /></div>
          {:else if percent !== undefined}
            <div class={['context', level(percent)]}>
              <span>Context{#if s.tokens?.context !== undefined && s.tokens.window}<small>{count(s.tokens.context)} of {count(s.tokens.window)} tokens</small>{/if}</span><b>{percent}%</b>
              <div class="track" role="meter" aria-label="Context in use" aria-valuenow={percent} aria-valuemin="0" aria-valuemax="100"><i style:width="{percent}%"></i></div>
            </div>
          {/if}
          {#if facts.length}<dl>{#each facts as f (f.what)}<div title={f.title}><dt>{f.what}</dt><dd class={f.state}>{f.value}</dd></div>{/each}</dl>{/if}
        </section>
      {/if}

      <div class="picks">
        {#if s.model || can.model}
          <button disabled={!can.model} onclick={() => (controls.picking = { id, what: 'model' })}><span><small>Model</small>{s.model ? modelName(s.model, s.effort) : 'Not reported'}</span>{#if can.model}<ChevronDown />{/if}</button>
        {/if}
        {#if s.effort || can.effort}
          <button disabled={!can.effort} onclick={() => (controls.picking = { id, what: 'effort' })}><span><small>Effort</small>{s.effort ? effortName(s.effort) : 'Not reported'}</span>{#if can.effort}<ChevronDown />{/if}</button>
        {/if}
        {#if s.permissionMode || can.modes.length}
          <button disabled={!can.modes.length} onclick={() => (controls.picking = { id, what: 'mode' })}><span class={{ risky: s.permissionMode === 'bypassPermissions' }}><small>Mode</small>{s.permissionMode ? modeLabel(s.permissionMode) : 'Not reported'}</span>{#if can.modes.length}<ChevronDown />{/if}</button>
        {/if}
      </div>

      <div class="place">
        {#if s.windowId}<button class="plain" onclick={() => (moving = true)}><AppWindow /><span>Window {windowPlace(s.tmuxSessionName || s.tmuxSession, s.windowIndex)}{sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}</span><b>Move</b></button>{/if}
        <button class="plain" title="Copy the folder" onclick={() => void copyText(s!.cwd)}><Folder /><span>{shortPath(s.cwd)}</span><b>Copy</b></button>
      </div>

      <div class="acts">
        {#if s.quick}<button title="It moves to your other conversations and no longer closes by itself" disabled={!!keeping.busy} onclick={() => void keep(s!)}><BookmarkCheck />Keep</button>{/if}
        <button aria-pressed={!!s.pinned} onclick={() => void label(s!, { pinned: !s!.pinned })}>{#if s.pinned}<PinOff />Unpin{:else}<Pin />Pin{/if}</button>
        {#if s.windowId}<button onclick={terminal}><SquareTerminal />Terminal</button>{/if}
        {#if s.state === 'working'}<button onclick={() => void stopAgent(s!)}><Square />Stop</button>{/if}
        {#if shelf.knows(s.host)}<button title="Close its window and keep it for later" onclick={() => shelve(s!)}><ShelfIcon />Shelve</button>{/if}
        <button class="danger" aria-label="Close conversation" onclick={() => (closing.asked = { id, phase: s!.state })}><X />Close</button>
      </div>
    {/if}
  </div>
  {/if}
  <CloseButton />
</dialog>

<style>
  dialog { width: min(30rem, calc(100vw - 2rem)); }
  dialog[open] { display: flex; flex-direction: column; overflow: hidden; }
  .sheet { display: grid; outline: none; grid-template-columns: minmax(0, 1fr); gap: 0.9rem; min-height: 0; margin: -1.1rem -1.25rem -1.25rem; padding: 1.1rem 1.25rem max(1.25rem, env(safe-area-inset-bottom)); overflow-y: auto; }
  .sheet > .head { margin: 0; }
  .about { flex: 1; min-width: 0; }
  .about p { display: flex; align-items: center; gap: 0.3rem; color: var(--state); font-size: 0.9rem; font-variant-numeric: tabular-nums; }
  .about p :global(svg) { width: 1rem; height: 1rem; }
  h2 button { min-height: 0; margin: -0.3rem 0 -0.3rem 0.15rem; padding: 0.45rem; vertical-align: middle; color: var(--quiet); }
  h2 button :global(svg) { width: 1rem; height: 1rem; }
  header input { flex: 1; min-width: 0; font-weight: 600; }
  form div { display: flex; justify-content: flex-end; gap: 0.4rem; }
  .own { margin-right: auto; padding-inline: 0.3rem; color: var(--link); }
  small { color: var(--quiet); font-size: 0.83rem; font-weight: 400; }
  section { display: grid; gap: 0.8rem; padding: 0.8rem 0.9rem; border-radius: 14px; background: var(--well); }
  .limits { display: grid; grid-template-columns: repeat(auto-fit, minmax(8rem, 1fr)); gap: 0.35rem 1.25rem; }
  .limits :global(.track) { background: var(--edge); }
  .limits :global(p) { font-size: 0.93rem; }
  .context { display: grid; grid-template-columns: 1fr auto; }
  .context small { margin-left: 0.6rem; }
  .track { position: relative; grid-column: 1 / -1; height: 0.45rem; margin-top: 0.3rem; overflow: hidden; border-radius: 999px; background: var(--edge); }
  .track i { position: absolute; inset: 0 auto 0 0; border-radius: 999px; background: var(--state); }
  dl { display: flex; flex-wrap: wrap; gap: 0.6rem 1.4rem; margin: 0; }
  dl div { flex: 1 0 auto; }
  dt { color: var(--quiet); font-size: 0.83rem; }
  dd { margin: 0; font-size: 1.1rem; font-weight: 650; line-height: 1.3; font-variant-numeric: tabular-nums; }
  dd:is(.working, .error) { color: var(--state); }
  .picks { display: flex; flex-wrap: wrap; gap: 0.5rem; }
  .picks:empty { display: none; }
  .picks button { flex: 1 1 auto; justify-content: space-between; gap: 0.25rem; min-width: 0; max-width: 100%; padding: 0.45rem 0.6rem; line-height: 1.35; text-align: left; }
  .picks button:disabled { opacity: 1; }
  .picks span { min-width: 0; font-weight: 600; overflow-wrap: anywhere; }
  .picks small { display: block; }
  .risky { color: var(--yellow); }
  .picks :global(svg), .place :global(svg) { flex: none; width: 1.1rem; height: 1.1rem; color: var(--quiet); }
  .place { display: grid; margin-inline: -0.6rem; }
  .place button { justify-content: flex-start; gap: 0.6rem; min-height: 2.75rem; padding: 0.3rem 0.6rem; line-height: 1.35; text-align: left; }
  .place span { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  .place b { color: var(--link); font-size: 0.92rem; font-weight: 600; }
  .acts { display: flex; gap: 0.5rem; }
  .acts button { flex: 1 1 0; flex-direction: column; gap: 0.15rem; min-width: 0; padding: 0.45rem 0.25rem; font-size: 0.92rem; }
</style>
