<script lang="ts">
  import { Plus } from '@lucide/svelte'
  import { flip } from 'svelte/animate'
  import { tick } from 'svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import StateIcon from './StateIcon.svelte'
  import StepIcon from './StepIcon.svelte'
  import TaskCount from './TaskCount.svelte'
  import Usage from './Usage.svelte'
  import { rowHeight, says } from './lib/board'
  import { takesFiles } from './lib/filedrop'
  import { arranged } from './lib/move'
  import { movable, moving } from './lib/move.svelte'
  import { usage } from './lib/usage.svelte'
  import { context } from './lib/menu.svelte'
  import { conversationMenu, hostMenu, pageMenu } from './lib/menus'
  import { motion } from './lib/prefs.svelte'
  import { swipeAway } from './lib/swipeaway'
  import { seen } from './lib/seen.svelte'
  import { needsYou, sessions } from './lib/sessions.svelte'
  import { ago, lasting, shortPath } from './lib/timeline'

  let { onnew }: { onnew: (host: string) => void } = $props()

  let all = $derived(arranged(sessions.all, sessions.hosts.map((h) => h.name), moving.shown))
  /** Hosts where it needs saying which tmux session a card is in. */
  let labelled = $derived(new Set(sessions.hosts.map((h) => h.name).filter((name) => moving.of(name).length > 1)))
  let lifted = $derived(moving.drag && new Set(all.filter((s) => s.windowId === moving.drag!.session.windowId).map((s) => s.id)))

  let now = $state(Date.now())
  /** Something counts seconds. */
  let counting = $derived(all.some((s) => s.state === 'working' && s.step?.startedAt))
  $effect(() => {
    // Seconds only where something runs
    const tick = () => { if (!document.hidden) now = Date.now() }
    tick()
    const timer = setInterval(tick, counting ? 1000 : 30_000)
    document.addEventListener('visibilitychange', tick)
    return () => { clearInterval(timer); document.removeEventListener('visibilitychange', tick) }
  })

  let board: HTMLElement
  let room: HTMLElement
  let cards: HTMLElement
  let plugs: HTMLElement
  let wires = $state.raw<{ id: string; state?: string; d: string }[]>([])
  let size = $state.raw([0, 0])

  /** One wire from each window down into the connector of its host, like in the logo. */
  function draw() {
    fit()
    const from = board.getBoundingClientRect()
    size = [from.width, from.height]
    wires = [...board.querySelectorAll<HTMLElement>('[data-plug]')].flatMap((plug) => wire(plug, from))
  }
  /** All rows are as high as the window leaves room for: what a card says never moves another one. */
  function fit() {
    const { gridTemplateColumns, rowGap } = getComputedStyle(cards)
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize)
    const rows = Math.ceil(all.length / gridTemplateColumns.split(' ').length)
    const cable = parseFloat(getComputedStyle(plugs).marginTop)
    const end = plugs.offsetHeight + parseFloat(getComputedStyle(board).paddingBottom)
    const height = rowHeight(room.clientHeight - cards.offsetTop - cable - end, rows, parseFloat(rowGap), 10 * rem, (rows > 1 ? 14 : 16) * rem)
    cards.style.setProperty('--row', `${height}px`)
  }
  function wire(plug: HTMLElement, from: DOMRect) {
    const to = plug.getBoundingClientRect()
    const windows = [...board.querySelectorAll<HTMLElement>('[data-window]')].filter((w) => w.dataset.host === plug.dataset.plug)
    const step = (to.width - 40) / Math.max(1, windows.length - 1)
    // From left to right, so that the wires do not cross at the connector
    const ranked = windows
      // Where a card is laid out, not where it glides just now
      .map((w) => ({ id: w.dataset.window!, state: w.dataset.state, box: new DOMRect(from.left + w.offsetLeft, from.top + w.offsetTop, w.offsetWidth, w.offsetHeight) }))
      .sort((a, b) => a.box.left - b.box.left || b.box.top - a.box.top)
    return ranked.map(({ id, state, box }, i) => {
      const x = box.left + box.width / 2 - from.left
      const y = box.bottom - from.top
      const x2 = to.left - from.left + (windows.length === 1 ? to.width / 2 : 20 + i * step)
      const y2 = to.top - from.top + 2
      const bend = Math.max(24, (y2 - y) * 0.6)
      return { id, state, d: `M${x} ${y}C${x} ${y + bend} ${x2} ${y2 - bend} ${x2} ${y2}` }
    })
  }
  $effect(() => {
    void [all, sessions.hosts.map((h) => h.link), usage.byHost]
    void tick().then(draw)
  })
  $effect(() => {
    const resized = new ResizeObserver(draw)
    // What is above the cards moves them without changing the board's size
    for (const node of [room, board, ...board.querySelectorAll('.usage, .windows')]) resized.observe(node)
    // Text in the page's font may wrap elsewhere
    void document.fonts.ready.then(() => board.isConnected && draw())
    return () => resized.disconnect()
  })

  let summary = $derived.by(() => {
    const working = all.filter((s) => s.state === 'working').length
    const waiting = all.filter(needsYou).length
    if (!all.length) return sessions.link === 'live' ? 'No agent is running in tmux.' : 'Connecting to tmux.'
    const failed = all.filter((s) => s.state === 'error').length
    const asking = waiting - failed
    if (asking && failed) return `${asking} ${asking === 1 ? 'needs' : 'need'} you, ${failed} failed.`
    if (failed) return `${failed} of ${all.length} failed.`
    if (waiting) return `${waiting} of ${all.length} ${waiting === 1 ? 'needs' : 'need'} you.`
    if (working) return `${working} of ${all.length} working. Nothing needs you.`
    return 'All quiet. Nothing needs you.'
  })
</script>

<div class="scroll" bind:this={room} {@attach context(pageMenu)}>
  <div class="board" bind:this={board}>
    <svg width={size[0]} height={size[1]} viewBox="0 0 {size[0]} {size[1]}" aria-hidden="true">
      {#each wires as wire (wire.id)}
        <g class={[wire.state, { lifted: lifted?.has(wire.id) }]}>
          <path d={wire.d} />
          {#if wire.state === 'working' || wire.state === 'waiting'}<path class="signal" d={wire.d} pathLength="100" />{/if}
        </g>
      {/each}
    </svg>
    <h2>{summary}</h2>
    <div class="usage"><Usage /></div>
    <div class={["windows", { many: all.length > 6 }]} bind:this={cards} data-cards>
      {#each all as s (s.id)}
        {const { lead, sort, code, since, text } = $derived(says(s))}
        {const fresh = $derived(seen.isNew(s))}
        <a
          href="#/s/{encodeURIComponent(s.id)}" data-window={s.id} data-host={s.host} data-state={s.state} animate:flip={{ duration: motion(350) }}
          class={[s.state, { lifted: lifted?.has(s.id), elsewhere: moving.drag && moving.drag.session.host !== s.host }]}
          {@attach movable(() => s, true)} {@attach takesFiles(() => s.id)} {@attach context(() => conversationMenu(s))} {@attach swipeAway(() => s)}
        >
          <span class="bar">{#if labelled.has(s.host)}<em title="tmux session">{s.tmuxSessionName}</em>{/if}<b>{s.windowIndex}:{s.windowName}</b><TaskCount session={s} /><StateIcon state={s.state} /></span>
          <strong>{s.title || s.windowName}</strong>
          <span class="says"><span>
            {#if lead}<span class="lead">{#if sort}<StepIcon {sort} />{/if}<b>{lead}</b></span>{/if}
            {#if code}<code>{code}</code>{/if}
            {#if text}<span class="text">{text}</span>{:else if !lead}Nothing said yet{/if}
          </span></span>
          <span class="foot" style:--agent={s.color}><ProgramIcon of={s.agent} /><span>{s.label ?? s.agent} in {shortPath(s.cwd).split('/').at(-1)}{sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}</span>{#if fresh}<mark>New</mark>{/if}{#if since}<time class="running" title="How long this step has run">{lasting((now - since) / 1000)}</time>{:else if s.since}<time>{ago(s.since, now / 1000)}</time>{/if}</span>
        </a>
      {/each}
    </div>
    <div class="plugs" bind:this={plugs}>
      {#each sessions.hosts as h (h.name)}
        <div class={["plug", { away: h.name && h.link !== 'live' }]} data-plug={h.name} title={h.problem} {@attach context(() => hostMenu(h.name))}>
          <span>{h.label || 'tmux'}{#if h.name && h.link !== 'live'}<small>{h.link === 'connecting' ? 'Connecting' : 'No answer'}</small>{/if}</span>
          {#if !sessions.several}<button class="primary" onclick={() => onnew('')}>Start a conversation</button>
          {:else if h.link === 'live'}<button class="primary icon" aria-label="Start a conversation on {h.label}" title="Start a conversation on {h.label}" onclick={() => onnew(h.name)}><Plus /></button>{/if}
        </div>
      {/each}
    </div>
  </div>
</div>

<style>
  .scroll { height: 100%; overflow: hidden auto; }
  .board { position: relative; display: flex; flex-direction: column; min-height: 100%; padding: clamp(1rem, 2.5vh, 1.75rem) clamp(1rem, 3vw, 2rem) 1.25rem; }
  h2 { position: relative; margin-bottom: 1rem; font-size: clamp(1.4rem, 2vw, 1.75rem); font-weight: 700; line-height: 1.2; letter-spacing: -0.02em; }
  .usage { position: relative; }
  .usage:has(> :global(section)) { margin-bottom: 1.25rem; }
  .windows { display: grid; grid-auto-rows: var(--row, 10.5rem); grid-template-columns: repeat(auto-fill, minmax(min(17rem, 100%), 1fr)); gap: 1.5rem; }
  a {
    position: relative; display: grid; grid-template-rows: auto auto minmax(0, 1fr) auto; grid-template-columns: minmax(0, 1fr); gap: 0.3rem; padding: 0 1rem 0.8rem; overflow: hidden;
    border: 1px solid color-mix(in oklab, var(--state, var(--quiet)) 40%, transparent); border-radius: 18px;
    background: var(--solid); color: inherit; text-decoration: none; box-shadow: var(--shadow);
    transition: transform 0.45s var(--spring), border-color 0.2s, box-shadow 0.3s;
  }
  a { touch-action: pan-y pinch-zoom; }
  /* Swiped: the card says what it does */
  a:global(.going)::after { content: 'Close'; position: absolute; inset: 0; display: grid; place-items: center; border-radius: inherit; background: color-mix(in oklab, var(--failed) 30%, var(--solid)); color: var(--failed); font-size: 1.1rem; font-weight: 700; opacity: calc(var(--go) * 0.85); }
  a:global(.sure)::after { background: var(--failed); color: var(--solid); opacity: 0.95; }
  a:hover { transform: translateY(-5px); border-color: var(--state, var(--link)); box-shadow: var(--shadow), 0 0 2.5rem -1rem var(--state, var(--link)); }
  .bar { display: flex; align-items: center; gap: 0.5rem; margin: 0 -1rem 0.4rem; padding: 0.35rem 1rem; background: color-mix(in oklab, var(--state, var(--quiet)) 14%, transparent); font: 0.84rem/1.5 var(--mono); white-space: nowrap; }
  .bar b { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; font-weight: inherit; }
  .bar em { max-width: 45%; overflow: hidden; text-overflow: ellipsis; padding: 0 0.45rem; border-radius: 7px; background: var(--well); color: var(--quiet); font-style: normal; }
  .lifted { opacity: 0.45; }
  a.lifted { border-style: dashed; border-color: var(--link); }
  g.lifted { opacity: 0.12; }
  .elsewhere { opacity: 0.3; }
  .bar :global(svg) { position: static; width: 1.2rem; height: 1.2rem; }
  strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 1.08rem; }
  /* Whole lines only, as many as the card has room for */
  .says { container-type: size; color: var(--quiet); font-size: 0.93rem; line-height: 1.45; overflow-wrap: anywhere; }
  .says > span { display: flex; flex-direction: column; gap: 0.25rem; max-height: 100%; overflow: hidden; }
  .says b, .says code, .text { --lines: 1; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: var(--lines); line-clamp: var(--lines); overflow: hidden; }
  .text { --lines: 2; }
  .lead ~ .text { --lines: 1; }
  .lead:only-child b { --lines: 2; }
  .lead { display: flex; align-items: flex-start; gap: 0.4rem; color: var(--text); }
  .lead :global(svg) { position: static; flex: none; width: 1em; height: 1.45em; color: var(--state); }
  .lead b { flex: 1; min-width: 0; font-weight: 600; }
  .says code { padding: 0.1rem 0.5rem; border-radius: 7px; background: var(--well); color: var(--text); font-size: 0.94em; }
  @container (min-height: 4.4em) { .text { --lines: 3; } }
  @container (min-height: 5em) { .says b { --lines: 2; } }
  @container (min-height: 6.4em) { .says code { --lines: 2; white-space: pre-wrap; } .text { --lines: 4; } .lead ~ .text { --lines: 2; } }
  @container (min-height: 7.8em) { .says code { --lines: 3; } .text { --lines: 5; } .lead ~ .text { --lines: 3; } }
  .error .says { color: color-mix(in oklab, var(--failed) 75%, var(--text)); }
  time { flex: none; font-variant-numeric: tabular-nums; }
  .running { color: var(--state); }
  mark { flex: none; padding: 0 0.5rem; border-radius: 999px; background: color-mix(in oklab, var(--state) 22%, transparent); color: var(--state); font-weight: 700; }
  .foot { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: flex; align-items: center; gap: 0.45rem; color: var(--quiet); font-size: 0.86rem; }
  .foot > span { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .foot :global(svg) { flex: none; width: 1rem; height: 1rem; }
  svg { position: absolute; inset: 0; pointer-events: none; }
  path { fill: none; stroke: color-mix(in oklab, var(--state, var(--quiet)) 45%, var(--ground)); stroke-width: 4; stroke-linecap: round; }
  .signal { stroke: var(--state); stroke-width: 5; stroke-dasharray: 7 93; animation: run 1.9s linear infinite; filter: drop-shadow(0 0 6px var(--state)); }
  .waiting .signal { stroke-dasharray: 3 9; animation-duration: 9s; }
  @keyframes run { from { stroke-dashoffset: 107; } to { stroke-dashoffset: 7; } }
  .plugs { display: flex; flex-wrap: wrap; justify-content: center; gap: 0.75rem clamp(0.75rem, 3vw, 2.5rem); margin-top: clamp(3.25rem, 9vh, 6rem); }
  .plug { position: relative; display: flex; align-items: center; gap: 1rem; min-width: min(20rem, 100%); min-height: 3.7rem; padding: 0.6rem 0.6rem 0.6rem 1.25rem; border: 1px solid var(--edge); border-radius: 18px; background: linear-gradient(var(--raised), var(--solid)); box-shadow: var(--shadow); }
  .plug span { flex: 1; font-size: 1.1rem; font-weight: 700; }
  .plug:not(:only-child) { min-width: 11rem; }
  .away { opacity: 0.6; }
  .plug small { display: block; color: var(--quiet); font-size: 0.8rem; font-weight: 400; }
  /* So that the connector stays in sight */
  .many { grid-template-columns: repeat(auto-fill, minmax(clamp(12.4rem, 21%, 15.5rem), 1fr)); gap: 1.1rem; }
  .many a { border-radius: 14px; }
</style>
