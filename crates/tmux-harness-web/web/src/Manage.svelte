<!-- All one can do to a conversation, and what there is to know about it. -->
<script lang="ts">
  import { ArrowLeft, ArrowLeftRight, ChevronRight, Copy, Cpu, Pin, PinOff, Shield, Square, SquareTerminal, X } from '@lucide/svelte'
  import { onMount } from 'svelte'
  import AgentMark from './AgentMark.svelte'
  import Move from './Move.svelte'
  import StateIcon from './StateIcon.svelte'
  import { call, session as path } from './lib/api'
  import { closing } from './lib/closing.svelte'
  import { choices, contextPercent, count, modeLabel, modelName } from './lib/controls'
  import { controls } from './lib/controls.svelte'
  import { copyText } from './lib/copy'
  import { windowKey, windowPlace } from './lib/hosts'
  import { label } from './lib/label.svelte'
  import { managing } from './lib/manage.svelte'
  import { stopAgent } from './lib/menus'
  import { sessions, stateLabel } from './lib/sessions.svelte'
  import { lasting, shortPath } from './lib/timeline'
  import type { Page } from './lib/types'
  import { level } from './lib/usage'

  let box: HTMLDialogElement
  const { id, move } = managing.asked!
  let moving = $state(move)
  /** The other computer is being chosen, which has a way back of its own. */
  let away = $state(false)
  let s = $derived(sessions.find(id))
  // Closed or moved meanwhile
  $effect(() => { if (!s) box.close() })

  let named = $derived(s?.title || s?.windowName || '')
  let typed = $state<string>()
  let name = $derived(typed ?? named)
  let changed = $derived(!!name.trim() && name.trim() !== named)
  let busy = $state(false)
  async function save(title: string) {
    if (!s || busy) return
    busy = true
    if (await label(s, { title })) typed = undefined
    busy = false
  }

  let can = $derived(choices(s?.agent ?? ''))
  let percent = $derived(contextPercent(s?.tokens))
  let running = $derived(s?.tasks?.filter((t) => t.status === 'running').length ?? 0)
  let now = $state(Date.now())
  let begun = $state.raw<{ at?: string; entries?: number }>({})
  let started = $derived(begun.at ? new Date(begun.at) : undefined)

  onMount(() => {
    box.showModal()
    // Not in the name, which would open a phone's keyboard
    box.focus()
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

<dialog bind:this={box} onclose={() => (managing.asked = undefined)} aria-labelledby="manage-title" onclick={(e) => { if (e.target === box) box.close() }}>
  {#if s}
  <div class="sheet">
    <header>
      {#if moving && !away}<button class="plain icon" aria-label="Back" onclick={() => (moving = false)}><ArrowLeft /></button>{:else}<AgentMark agent={s.agent} color={s.color} />{/if}
      <h2 id="manage-title">{moving ? `Move “${named}”` : 'Manage conversation'}</h2>
      <button class="plain icon" aria-label="Done" onclick={() => box.close()}><X /></button>
    </header>
    {#if moving}
      <Move session={s} bind:away ondone={() => box.close()} />
    {:else}
      <form onsubmit={(e) => { e.preventDefault(); if (changed) void save(name.trim()) }}>
        <input type="text" aria-label="Name" maxlength="200" autocomplete="off" value={name} oninput={(e) => (typed = e.currentTarget.value)} />
        {#if changed}<button class="primary" disabled={busy}>Rename</button>{/if}
      </form>
      {#if s.renamed && !changed}<button class="plain own" disabled={busy} onclick={() => save('')}>Use the agent's title</button>{/if}

      <div class="quick">
        <button aria-pressed={!!s.pinned} onclick={() => void label(s!, { pinned: !s!.pinned })}>{#if s.pinned}<PinOff />Unpin{:else}<Pin />Pin{/if}</button>
        {#if s.windowId}<button onclick={terminal}><SquareTerminal />Terminal</button>{/if}
        {#if s.state === 'working'}<button onclick={() => void stopAgent(s!)}><Square />Stop</button>{/if}
      </div>

      <div class="rows">
        {#if s.windowId}
          <button class="plain" onclick={() => (moving = true)}><ArrowLeftRight /><span>Move<small>Window {windowPlace(s.tmuxSessionName || s.tmuxSession, s.windowIndex)}{sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}</small></span><ChevronRight /></button>
        {/if}
        {#if can.model}
          <button class="plain" onclick={() => (controls.picking = { id, what: 'model' })}><Cpu /><span>Model<small>{s.model ? modelName(s.model) : 'Not reported'}{s.effort ? `, ${s.effort} effort` : ''}</small></span><ChevronRight /></button>
        {/if}
        {#if can.modes.length}
          <button class="plain" onclick={() => (controls.picking = { id, what: 'mode' })}><Shield /><span>Permission mode<small>{s.permissionMode ? modeLabel(s.permissionMode) : 'Not reported'}</small></span><ChevronRight /></button>
        {/if}
        <button class="plain danger" onclick={() => (closing.asked = { id, phase: s!.state })}><X /><span>Close conversation<small>Ends the agent. You can resume it later.</small></span></button>
      </div>

      <section aria-label="Statistics">
        {#if percent !== undefined}
          <div class={['context', level(percent)]}>
            <span>Context</span><span>{#if s.tokens?.context !== undefined && s.tokens.window}<small>{count(s.tokens.context)} of {count(s.tokens.window)} tokens</small>{/if}<b>{percent}%</b></span>
            <div class="track" role="meter" aria-label="Context in use" aria-valuenow={percent} aria-valuemin="0" aria-valuemax="100"><i style:width="{percent}%"></i></div>
          </div>
        {/if}
        <dl>
          <dt>State</dt>
          <dd class={['state', s.state ?? 'idle']}><StateIcon state={s.state} label="" />{stateLabel[s.state ?? 'idle']}{s.since ? ` for ${lasting(now / 1000 - s.since)}` : ''}</dd>
          {#if started}<dt>Started</dt><dd>{started.toLocaleString([], { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })}</dd>{/if}
          {#if begun.entries}<dt>Messages and steps</dt><dd>{begun.entries.toLocaleString()}</dd>{/if}
          {#if running}<dt>In the background</dt><dd>{running} running</dd>{/if}
          {#if percent === undefined && s.tokens?.context !== undefined}<dt>In context</dt><dd>{count(s.tokens.context)} tokens</dd>{/if}
          {#if s.tokens?.total}<dt>Used in all</dt><dd>{count(s.tokens.total)} tokens</dd>{/if}
          {#if s.tokens?.cost !== undefined}<dt>Cost</dt><dd>${s.tokens.cost.toFixed(2)}</dd>{/if}
          {#if !can.model && s.model}<dt>Model</dt><dd>{modelName(s.model)}</dd>{/if}
          <dt>Folder</dt>
          <dd class="folder"><span>{shortPath(s.cwd)}</span><button class="plain icon" aria-label="Copy the folder" title="Copy" onclick={() => void copyText(s!.cwd)}><Copy /></button></dd>
        </dl>
      </section>
    {/if}
  </div>
  {/if}
</dialog>

<style>
  dialog { width: min(30rem, calc(100vw - 2rem)); padding: 0; outline: none; }
  .sheet { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.9rem; padding: 1rem 1.25rem 1.25rem; }
  header { display: flex; align-items: center; gap: 0.6rem; }
  h2 { flex: 1; min-width: 0; margin: 0; overflow: hidden; font-size: 1.25rem; text-overflow: ellipsis; white-space: nowrap; }
  form { display: flex; gap: 0.4rem; }
  form input { flex: 1; min-width: 0; font-weight: 600; }
  .own { justify-self: start; min-height: 2rem; margin-top: -0.5rem; color: var(--link); font-size: 0.9rem; }
  .quick { display: flex; gap: 0.4rem; }
  .quick button { flex: 1; min-height: 2.75rem; }
  .rows { display: grid; gap: 0.1rem; margin-inline: -0.6rem; }
  .rows button { justify-content: flex-start; gap: 0.8rem; min-height: 3rem; padding: 0.35rem 0.6rem; text-align: left; }
  .rows span { flex: 1; min-width: 0; font-weight: 600; overflow-wrap: anywhere; }
  .rows small { display: block; color: var(--quiet); font-size: 0.86rem; font-weight: 400; }
  .rows :global(svg) { flex: none; color: var(--quiet); }
  section { display: grid; gap: 0.75rem; padding: 0.8rem 0.9rem; border-radius: 14px; background: var(--well); }
  .context { display: grid; grid-template-columns: 1fr auto; }
  .context small { margin-right: 0.6rem; color: var(--quiet); font-size: 0.86rem; }
  .track { position: relative; grid-column: 1 / -1; height: 0.45rem; margin-top: 0.3rem; overflow: hidden; border-radius: 999px; background: var(--edge); }
  .track i { position: absolute; inset: 0 auto 0 0; border-radius: 999px; background: var(--state); }
  dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 0.3rem 1rem; margin: 0; }
  dt { color: var(--quiet); }
  dd { margin: 0; text-align: right; font-variant-numeric: tabular-nums; }
  .state, .folder { display: flex; align-items: center; justify-content: flex-end; gap: 0.35rem; }
  .state { white-space: nowrap; }
  .state :global(svg) { width: 1.1rem; height: 1.1rem; }
  .folder span { min-width: 0; overflow-wrap: anywhere; }
  .folder button { flex: none; width: 2.2rem; min-height: 2.2rem; margin: -0.4rem -0.5rem -0.4rem 0; color: var(--quiet); }
  .rows .danger :global(svg) { color: inherit; }
  @media (max-width: 50rem) {
    dialog { width: 100%; max-width: 100%; max-height: 88dvh; margin: auto 0 0; border-width: 1px 0 0; border-radius: 22px 22px 0 0; }
    .sheet { padding-bottom: max(1.25rem, env(safe-area-inset-bottom)); }
  }
</style>
