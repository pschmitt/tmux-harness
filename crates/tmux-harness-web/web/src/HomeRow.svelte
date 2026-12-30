<script lang="ts">
  import { CloudOff, Pin } from '@lucide/svelte'
  import HostIcon from './HostIcon.svelte'
  import AgentMark from './AgentMark.svelte'
  import MoveBar from './MoveBar.svelte'
  import TaskCount from './TaskCount.svelte'
  import { says } from './lib/board'
  import { hops } from './lib/hop.svelte'
  import { takesFiles } from './lib/filedrop'
  import { context } from './lib/menu.svelte'
  import { conversationMenu } from './lib/menus'
  import { movable } from './lib/move.svelte'
  import { clock } from './lib/offline.svelte'
  import { outbox } from './lib/outbox.svelte'
  import { seen } from './lib/seen.svelte'
  import { needsYou, sessions } from './lib/sessions.svelte'
  import { swipeAway } from './lib/swipeaway'
  import { ago, lasting } from './lib/timeline'
  import type { Session } from './lib/types'

  /** A conversation on the start page that asks nothing. `now` in Unix milliseconds. */
  let { s, now, touch, current = false }: { s: Session; now: number; touch: boolean; current?: boolean } = $props()

  let what = $derived(says(s))
  let line = $derived([what.lead, what.text].filter(Boolean).join(', '))
  // The answer is all one wants of a quick chat, however old
  let idle = $derived((s.state ?? 'idle') === 'idle' && !s.quick)
</script>

<div class={["slot", idle ? 'idle' : s.state === 'idle' ? 'done' : s.state]} {@attach context(() => conversationMenu(s))} {@attach swipeAway(() => s)}>
  <a href="#/s/{encodeURIComponent(s.id)}" aria-current={current ? 'page' : undefined} class={{ stale: sessions.stale(s) }} {@attach movable(() => s, touch)} {@attach takesFiles(() => s.id)}>
    <!-- Their group says it for all others -->
    <AgentMark agent={s.agent} color={s.color} state={s.quick && !needsYou(s) ? s.state : undefined} />
    <span class="title">{s.title || s.windowName}</span>
    <span class="when">
      {#if s.pinned}<Pin aria-label="Pinned" />{/if}
      {#if s.host}<b><HostIcon host={s.host} small />{sessions.on(s.host)?.label}</b>{/if}
      <TaskCount session={s} />
      {#if outbox.entries.some((e) => e.to === s.id && !outbox.busy.includes(e.id))}<CloudOff role="img" aria-label="A prompt is not sent yet" />{/if}
      {#if seen.isNew(s)}<i role="img" aria-label="New" title="New since you looked"></i>{/if}
      {#if sessions.stale(s)}<span title="Its computer is away. This is from then"><CloudOff aria-hidden="true" /><time>{clock(sessions.stale(s)!)}</time></span>{:else if what.since}<time title="How long this step has run">{lasting((now - what.since) / 1000)}</time>{:else if s.since}<time>{ago(s.since, now / 1000)}</time>{/if}
    </span>
    {#if hops.moving(s)}<span class="says"><MoveBar {s} /></span>
    {:else if !idle}<span class="says">{line || 'Nothing said yet'}</span>{/if}
  </a>
</div>

<style>
  .slot { position: relative; isolation: isolate; touch-action: pan-y; }
  a { position: relative; display: grid; grid-template-columns: auto minmax(0, 1fr) auto; column-gap: 0.75rem; align-items: center; margin-inline: -0.6rem; padding: 0.6rem; border-radius: 13px; color: inherit; line-height: 1.35; text-decoration: none; transition: background 0.15s; }
  .stale { opacity: 0.6; }
  .when span { display: inline-flex; align-items: center; gap: 0.3rem; }
  a[aria-current] { background: color-mix(in oklab, var(--link) 16%, transparent); }
  a:hover { background: color-mix(in oklab, var(--quiet) 11%, transparent); }
  a :global(.mark) { grid-row: 1 / 3; width: 2.25rem; height: 2.25rem; border-radius: 12px; }
  .title, .says { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .title { font-weight: 650; }
  .says { grid-column: 2 / -1; color: var(--quiet); font-size: 0.93rem; }
  .error .says { color: var(--state); }
  .when { display: flex; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.875rem; white-space: nowrap; }
  .when b { padding: 0.05rem 0.45rem; border-radius: 7px; background: color-mix(in oklab, var(--link) 16%, transparent); color: var(--text); font-weight: 600; }
  .when i { width: 0.55rem; height: 0.55rem; border-radius: 50%; background: var(--state); }
  time { font-variant-numeric: tabular-nums; }
  .idle a { min-height: 2.75rem; padding-block: 0.3rem; }
  .idle :global(.mark) { grid-row: 1; width: 1.6rem; height: 1.6rem; border-radius: 9px; }
  .idle :global(.mark svg) { width: 1rem; height: 1rem; }
  .idle .title { color: var(--quiet); font-weight: 400; }
  /* Swiped: what it does comes in from the side it leaves free */
  .slot:global(.going)::before, .slot:global(.going)::after {
    content: 'Close'; position: absolute; inset-block: 1px; width: 100vw; padding-inline: 1.25rem; border-radius: 13px; display: flex; align-items: center;
    background: color-mix(in oklab, var(--failed) 22%, transparent); color: var(--failed); font-weight: 650;
  }
  .slot:global(.going)::before { right: calc(100% + 0.8rem); justify-content: flex-end; }
  .slot:global(.going)::after { left: calc(100% + 0.8rem); }
  .slot:global(.sure)::before, .slot:global(.sure)::after { background: var(--failed); color: var(--solid); }
</style>
