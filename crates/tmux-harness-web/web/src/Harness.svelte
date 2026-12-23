<script lang="ts">
  import { Plus } from '@lucide/svelte'
  import { flip } from 'svelte/animate'
  import { tick } from 'svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Usage from './Usage.svelte'
  import { usage } from './lib/usage.svelte'
  import { motion } from './lib/prefs.svelte'
  import { needsYou, sessions, stateLabel } from './lib/sessions.svelte'
  import { shortPath } from './lib/timeline'
  import type { Session } from './lib/types'

  let { onnew }: { onnew: (host: string) => void } = $props()

  const place = (s: Session) => sessions.hosts.findIndex((h) => h.name === s.host)
  const order = (a: Session, b: Session) => place(a) - place(b) || a.tmuxSession.localeCompare(b.tmuxSession, undefined, { numeric: true }) || a.windowIndex - b.windowIndex
  let all = $derived([...sessions.all].sort(order))

  let board: HTMLElement
  let wires = $state.raw<{ id: string; state?: string; d: string }[]>([])
  let size = $state.raw([0, 0])

  /** One wire from each window down into the connector of its host, like in the logo. */
  function draw() {
    const from = board.getBoundingClientRect()
    size = [from.width, from.height]
    wires = [...board.querySelectorAll<HTMLElement>('[data-plug]')].flatMap((plug) => wire(plug, from))
  }
  function wire(plug: HTMLElement, from: DOMRect) {
    const to = plug.getBoundingClientRect()
    const windows = [...board.querySelectorAll<HTMLElement>('[data-window]')].filter((w) => w.dataset.host === plug.dataset.plug)
    const step = (to.width - 40) / Math.max(1, windows.length - 1)
    // From left to right, so that the wires do not cross at the connector
    const ranked = windows
      .map((w) => ({ id: w.dataset.window!, state: w.dataset.state, box: w.getBoundingClientRect() }))
      .sort((a, b) => a.box.left - b.box.left || b.box.top - a.box.top)
    return ranked.map(({ id, state, box }, i) => {
      const x = box.left + box.width / 2 - from.left
      const y = box.bottom - from.top
      const x2 = to.left - from.left + (windows.length === 1 ? to.width / 2 : 20 + i * step)
      const y2 = to.top - from.top + 2
      const bend = Math.max(40, (y2 - y) * 0.6)
      return { id, state, d: `M${x} ${y}C${x} ${y + bend} ${x2} ${y2 - bend} ${x2} ${y2}` }
    })
  }
  $effect(() => {
    void [all, sessions.hosts.map((h) => h.link), usage.byHost]
    void tick().then(draw)
  })
  $effect(() => {
    const resized = new ResizeObserver(draw)
    resized.observe(board)
    return () => resized.disconnect()
  })

  let summary = $derived.by(() => {
    const working = all.filter((s) => s.state === 'working').length
    const waiting = all.filter(needsYou).length
    if (!all.length) return sessions.link === 'live' ? 'No agent is running in tmux.' : 'Connecting to tmux.'
    if (waiting) return `${waiting} of ${all.length} ${waiting === 1 ? 'needs' : 'need'} you.`
    if (working) return `${working} of ${all.length} working. Nothing needs you.`
    return 'All quiet. Nothing needs you.'
  })
</script>

<div class="scroll">
  <div class="board" bind:this={board}>
    <svg width={size[0]} height={size[1]} viewBox="0 0 {size[0]} {size[1]}" aria-hidden="true">
      {#each wires as wire (wire.id)}
        <g class={wire.state}>
          <path d={wire.d} />
          {#if wire.state === 'working' || wire.state === 'waiting'}<path class="signal" d={wire.d} pathLength="100" />{/if}
        </g>
      {/each}
    </svg>
    <h2>{summary}</h2>
    <div class="usage"><Usage /></div>
    <div class={["windows", { many: all.length > 6 }]}>
      {#each all as s (s.id)}
        <a href="#/s/{encodeURIComponent(s.id)}" data-window={s.id} data-host={s.host} data-state={s.state} class={s.state} animate:flip={{ duration: motion(350) }}>
          <span class="bar"><i></i>{s.windowIndex}:{s.windowName}<span>{s.state ? stateLabel[s.state] : ''}</span></span>
          <strong>{s.title || s.windowName}</strong>
          <span class="says">{s.dialog?.question || s.lastSnippet || 'Nothing said yet'}</span>
          <span class="foot" style:--agent={s.color}><ProgramIcon of={s.agent} />{s.label ?? s.agent} in {shortPath(s.cwd).split('/').at(-1)}{sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}</span>
        </a>
      {/each}
    </div>
    <div class="plugs">
      {#each sessions.hosts as h (h.name)}
        <div class={["plug", { away: h.name && h.link !== 'live' }]} data-plug={h.name} title={h.problem}>
          <span>{h.label || 'tmux'}{#if h.name && h.link !== 'live'}<small>{h.link === 'connecting' ? 'Connecting' : 'No answer'}</small>{/if}</span>
          {#if !sessions.several}<button class="primary" onclick={() => onnew('')}>Start a conversation</button>
          {:else if h.link === 'live'}<button class="primary icon" aria-label="Start a conversation on {h.label}" title="Start a conversation on {h.label}" onclick={() => onnew(h.name)}><Plus /></button>{/if}
        </div>
      {/each}
    </div>
  </div>
</div>

<style>
  .scroll { height: 100%; overflow-y: auto; }
  .board { position: relative; display: flex; flex-direction: column; min-height: 100%; padding: clamp(1.5rem, 5vh, 3.5rem) clamp(1rem, 4vw, 3rem) 2rem; }
  h2 { position: relative; max-width: 20ch; margin-bottom: clamp(1.5rem, 5vh, 3rem); font-size: clamp(1.9rem, 4vw, 3.2rem); font-weight: 700; line-height: 1.08; letter-spacing: -0.03em; }
  .usage { position: relative; }
  .usage:has(> :global(section)) { margin-bottom: 1.5rem; }
  .windows { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(17rem, 100%), 1fr)); gap: 1.5rem; }
  a {
    position: relative; display: grid; grid-template-rows: auto auto 1fr auto; gap: 0.3rem; min-height: 10.5rem; padding: 0 1rem 0.8rem; overflow: hidden;
    border: 1px solid color-mix(in oklab, var(--state, var(--quiet)) 40%, transparent); border-radius: 18px;
    background: var(--solid); color: inherit; text-decoration: none; box-shadow: var(--shadow);
    transition: transform 0.45s var(--spring), border-color 0.2s, box-shadow 0.3s;
  }
  a:hover { transform: translateY(-5px); border-color: var(--state, var(--link)); box-shadow: var(--shadow), 0 0 2.5rem -1rem var(--state, var(--link)); }
  .bar { display: flex; align-items: center; gap: 0.5rem; margin: 0 -1rem 0.4rem; padding: 0.35rem 1rem; background: color-mix(in oklab, var(--state, var(--quiet)) 14%, transparent); font: 0.84rem/1.5 var(--mono); white-space: nowrap; }
  .bar i { width: 0.55rem; height: 0.55rem; border-radius: 50%; background: var(--state, var(--quiet)); }
  .bar span { margin-left: auto; color: color-mix(in oklab, var(--state, var(--quiet)) 75%, var(--text)); font-family: var(--sans); font-weight: 600; }
  strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 1.08rem; }
  .says { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; overflow: hidden; align-self: start; color: var(--quiet); font-size: 0.93rem; overflow-wrap: anywhere; }
  .foot { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: flex; align-items: center; gap: 0.45rem; color: var(--quiet); font-size: 0.86rem; }
  .foot :global(svg) { flex: none; width: 1rem; height: 1rem; }
  svg { position: absolute; inset: 0; pointer-events: none; }
  path { fill: none; stroke: color-mix(in oklab, var(--state, var(--quiet)) 45%, var(--ground)); stroke-width: 4; stroke-linecap: round; }
  .signal { stroke: var(--state); stroke-width: 5; stroke-dasharray: 7 93; animation: run 1.9s linear infinite; filter: drop-shadow(0 0 6px var(--state)); }
  .waiting .signal { stroke-dasharray: 3 9; animation-duration: 9s; }
  @keyframes run { from { stroke-dashoffset: 107; } to { stroke-dashoffset: 7; } }
  .plugs { display: flex; flex-wrap: wrap; justify-content: center; gap: 0.75rem clamp(0.75rem, 3vw, 2.5rem); margin-top: auto; }
  .plug { position: relative; display: flex; align-items: center; gap: 1rem; min-width: min(20rem, 100%); min-height: 3.7rem; padding: 0.6rem 0.6rem 0.6rem 1.25rem; border: 1px solid var(--edge); border-radius: 18px; background: linear-gradient(var(--raised), var(--solid)); box-shadow: var(--shadow); }
  .plug span { flex: 1; font-size: 1.1rem; font-weight: 700; }
  .plug:not(:only-child) { min-width: 11rem; }
  .away { opacity: 0.6; }
  .plug small { display: block; color: var(--quiet); font-size: 0.8rem; font-weight: 400; }
  .windows { padding-bottom: 7rem; }
  /* So that the connector stays in sight */
  .many { grid-template-columns: repeat(auto-fill, minmax(min(13.5rem, 100%), 1fr)); gap: 1.1rem; }
  .many a { min-height: 0; border-radius: 14px; }
  .many .says { -webkit-line-clamp: 1; line-clamp: 1; }
</style>
