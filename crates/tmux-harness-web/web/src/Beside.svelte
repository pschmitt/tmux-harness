<script lang="ts">
  import { Menu, SquareTerminal } from '@lucide/svelte'
  import HostIcon from './HostIcon.svelte'
  import AgentMark from './AgentMark.svelte'
  import Message from './Message.svelte'
  import Work from './Work.svelte'
  import { says } from './lib/board'
  import { windowPlace } from './lib/hosts'
  import { phone } from './lib/layout'
  import { near } from './lib/near.svelte'
  import { prefs } from './lib/prefs.svelte'
  import { sessions } from './lib/sessions.svelte'
  import { blocks } from './lib/timeline'
  import type { Session } from './lib/types'

  /** The conversation next to the open one: what a swipe pulls in. Its end, or until that is here what the list knows of it. */
  let { s, before }: { s: Session; before: boolean } = $props()
  let all = $derived(blocks(near.of(s.id) ?? []))
  let end = $derived(all.slice(-8))
</script>

<div class={['beside', { before }]} aria-hidden="true" inert>
  <header class={s.state}>
    {#if phone.current}<span class="menu"><Menu /></span>{/if}
    <AgentMark agent={s.agent} color={s.color} state={s.state} />
    <div>
      <b><span>{s.title || s.windowName}</span></b>
      <small>{#if sessions.several}<HostIcon host={s.host} small />{sessions.on(s.host)?.label} {/if}<SquareTerminal />{windowPlace(s.tmuxSessionName || s.tmuxSession, s.windowIndex)}</small>
    </div>
  </header>
  <div class="end">
    <div class={['column', { whole: all.length && all.length === end.length }]}>
      {#each end as block, n (block.id)}
        <div class="block">
          <svelte:boundary>
            {#if block.type === 'work'}<Work items={block.items} conversation={s.id} />
            {:else if block.type === 'notes'}{#each block.items.slice(-2) as item (item.id)}<Message {item} session={s} />{/each}
            {:else}<Message item={block.item} closing={n === end.length - 1 && s.state !== 'working'} session={s} />{/if}
            {#snippet failed()}{/snippet}
          </svelte:boundary>
        </div>
      {:else}<p>{says(s).text}</p>{/each}
      {#if end.length && s.state === 'working'}<div class="busy"><i></i><i></i><i></i><span>Working</span></div>{/if}
    </div>
  </div>
  <div class={['pill', { tall: prefs.promptBox === 'traditional' }]}>Message {s.label ?? s.agent}…</div>
</div>

<style>
  .beside { position: absolute; z-index: 1; inset: 0 auto 0 calc(100% + var(--gap)); display: flex; flex-direction: column; width: 100%; background: var(--pane); pointer-events: none; }
  .before { left: calc(-100% - var(--gap)); }
  header { display: flex; align-items: center; gap: 0.75rem; min-height: var(--head); padding: 0.3rem 0.9rem 0.3rem 1.25rem; border-bottom: 1px solid var(--edge); }
  header :global(.mark) { flex: none; width: 2rem; height: 2rem; border-radius: 11px; }
  header div { min-width: 0; line-height: 1.3; }
  b { display: flex; align-items: center; gap: 0.4rem; font-size: 1.05rem; font-weight: 650; }
  b span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  small { display: flex; align-items: center; gap: 0.35rem; color: var(--quiet); font-size: 0.85rem; white-space: nowrap; }
  small :global(svg) { width: 1em; height: 1em; }
  .menu { display: grid; place-items: center; width: 2.5rem; }
  /* Where the end of the conversation will be */
  .end { display: flex; flex: 1; flex-direction: column; justify-content: flex-end; min-height: 0; overflow: hidden; mask: linear-gradient(transparent, #000 0.9rem calc(100% - 1rem), transparent); }
  .column { display: grid; flex: none; grid-template-columns: minmax(0, 1fr); gap: 0.85rem; width: 100%; max-width: 54rem; margin-inline: auto; padding: 0.9rem 1.25rem 1rem; line-height: 1.45; overflow-wrap: anywhere; }
  /* A short one begins at the top, as it will */
  .whole { margin-bottom: auto; }
  .block { position: relative; display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.4rem; }
  .busy { display: flex; align-items: center; gap: 0.25rem; color: var(--quiet); }
  .busy i { width: 0.4rem; height: 0.4rem; border-radius: 50%; background: var(--working); }
  .busy span { margin-left: 0.5rem; }
  .pill { flex: none; padding: 0.7rem 3rem; color: var(--quiet); line-height: 1.6rem; width: calc(100% - 3rem); max-width: 51rem; height: 3rem; margin: 0.25rem auto calc(var(--foot) - 3.25rem); border-radius: 1.5rem; background: color-mix(in srgb, var(--text) 7%, var(--page)); }
  .tall { height: 6.25rem; margin-bottom: calc(var(--foot) - 6.25rem); padding: 0.95rem 1rem; border: 1px solid var(--prompt-edge); border-radius: var(--prompt-round); background: var(--prompt); }
  @media (max-width: 50rem) {
    header { gap: 0.4rem; padding-inline: 0.75rem 0.5rem; }
    header :global(.mark) { width: 1.75rem; height: 1.75rem; border-radius: 9px; }
    b { font-size: 1rem; }
    .column { padding-inline: 0.9rem; }
  }
</style>
