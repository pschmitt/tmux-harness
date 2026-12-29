<script lang="ts">
  import { TriangleAlert, Check, X } from '@lucide/svelte'
  import HostIcon from './HostIcon.svelte'
  import AgentMark from './AgentMark.svelte'
  import type { Asking } from './lib/asking.svelte'
  import { takesFiles } from './lib/filedrop'
  import { context } from './lib/menu.svelte'
  import { conversationMenu } from './lib/menus'
  import { movable } from './lib/move.svelte'
  import { clock } from './lib/offline.svelte'
  import { answers, sessions } from './lib/sessions.svelte'
  import { swipeAway } from './lib/swipeaway'
  import { ago } from './lib/timeline'
  import type { Session } from './lib/types'

  /** A question on the start page, with its answers when all of it can be read there. */
  let { s, asking, now, touch }: { s: Session; asking: Asking; now: number; touch: boolean } = $props()

  let dialog = $derived(s.dialog)
  let choices = $derived(sessions.stale(s) ? [] : answers(dialog))
  let question = $derived(dialog?.questions?.[0]?.question ?? dialog?.title ?? dialog?.question ?? s.lastSnippet ?? 'It waits for you')
  let more = $derived((dialog?.questions?.length ?? 0) - 1)
  let title = $derived(s.title || s.windowName)
  let href = $derived(`#/s/${encodeURIComponent(s.id)}`)
</script>

<article class={["ask", { stale: sessions.stale(s) }]} {@attach context(() => conversationMenu(s))} {@attach swipeAway(() => s)} {@attach takesFiles(() => s.id)}>
  <a {href} {@attach movable(() => s, touch)}>
    <AgentMark agent={s.agent} color={s.color} />
    <span class="title">{title}</span>
    <span class="when">{#if s.host}<b><HostIcon host={s.host} small />{sessions.on(s.host)?.label}</b>{/if}{#if sessions.stale(s)}From {clock(sessions.stale(s)!)}{:else}{s.since ? ago(s.since, now / 1000) : ''}{/if}</span>
    <span class="question">{question}{#if more > 0}<small>and {more} more {more === 1 ? 'question' : 'questions'}</small>{/if}</span>
  </a>
  {#if dialog?.detail?.length}<code class={{ cut: !choices.length }}>{dialog.detail.join('\n')}</code>{/if}
  {#if dialog?.warning}<p><TriangleAlert />{dialog.warning}</p>{/if}
  <div class={["choices", { tall: choices.some((c) => c.hint || c.label.length > 22) }]}>
    {#each choices as c, i (c.key)}
      <button class={{ primary: c.sure && i === 0 }} disabled={asking.held(s)} aria-label="{c.label}: {title}" onclick={() => asking.answer(s, c)}>{#if c.label === 'Allow'}<Check />{:else if c.label === 'Deny'}<X />{/if}<span>{c.label}{#if c.hint}<small>{c.hint}</small>{/if}</span></button>
    {:else}
      <a class="open" {href}>Open to answer</a>
    {/each}
  </div>
  {#if asking.sending(s)}<p class="sending" role="status">Sending answer</p>{/if}
</article>

<style>
  .ask { position: relative; display: grid; align-content: start; gap: 0.65rem; min-width: 0; padding: 0.8rem; border: 1px solid color-mix(in oklab, var(--waiting) 45%, transparent); border-radius: 18px; background: color-mix(in oklab, var(--waiting) 8%, var(--solid)); touch-action: pan-y; }
  a { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; column-gap: 0.7rem; align-items: center; border-radius: 12px; color: inherit; line-height: 1.35; text-decoration: none; }
  a :global(.mark) { grid-row: 1 / 3; align-self: start; width: 2.25rem; height: 2.25rem; margin-top: 0.1rem; border-radius: 12px; }
  .stale { opacity: 0.6; }
  .title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 650; }
  .when { color: var(--quiet); font-size: 0.875rem; white-space: nowrap; }
  .when b { margin-right: 0.45rem; padding: 0.05rem 0.45rem; border-radius: 7px; background: color-mix(in oklab, var(--link) 16%, transparent); color: var(--text); font-weight: 600; }
  .question { grid-column: 2 / -1; overflow-wrap: anywhere; }
  .question small { margin-left: 0.4rem; color: var(--quiet); font-size: 0.875rem; }
  code { padding: 0.5rem 0.75rem; border-radius: 11px; background: var(--well); font-size: 0.9rem; line-height: 1.45; white-space: pre-wrap; overflow-wrap: anywhere; }
  /* Not whole, and not to be answered here */
  .cut { display: -webkit-box; padding-block: 0; border-block: 0.5rem solid var(--well); overflow: hidden; -webkit-box-orient: vertical; -webkit-line-clamp: 5; line-clamp: 5; }
  p { display: flex; gap: 0.5rem; color: var(--waiting); font-size: 0.9rem; }
  p :global(svg) { margin-top: 0.15rem; }
  .sending { color: var(--quiet); }
  .choices { display: grid; grid-template-columns: repeat(auto-fit, minmax(8rem, 1fr)); gap: 0.6rem; }
  .tall { grid-template-columns: 1fr; }
  .choices button, .open { min-height: 2.75rem; font-weight: 650; overflow-wrap: anywhere; }
  .tall button { justify-content: flex-start; padding-inline: 0.9rem; text-align: left; }
  .choices small { display: block; color: var(--quiet); font-size: 0.86rem; font-weight: 400; }
  .open { display: grid; place-items: center; grid-template-columns: 1fr; border: 1px solid var(--edge); border-radius: 12px; background: var(--raised); }
  .open:hover { border-color: color-mix(in oklab, var(--link) 60%, transparent); }
  /* Swiped: it says what that does */
  .ask:global(.going)::after { content: 'Close'; position: absolute; inset: -1px; display: grid; place-items: center; border-radius: inherit; background: color-mix(in oklab, var(--failed) 30%, var(--solid)); color: var(--failed); font-size: 1.1rem; font-weight: 700; opacity: calc(var(--go) * 0.85); }
  .ask:global(.sure)::after { background: var(--failed); color: var(--solid); opacity: 0.95; }
</style>
