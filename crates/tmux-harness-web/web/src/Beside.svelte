<script lang="ts">
  import { Menu, SquareTerminal } from '@lucide/svelte'
  import HostIcon from './HostIcon.svelte'
  import AgentMark from './AgentMark.svelte'
  import { says } from './lib/board'
  import { windowPlace } from './lib/hosts'
  import { phone } from './lib/layout'
  import { prefs } from './lib/prefs.svelte'
  import { sessions } from './lib/sessions.svelte'
  import type { Session } from './lib/types'

  /** The conversation next to the open one, as far as the list knows it: what a swipe pulls in. */
  let { s, before }: { s: Session; before: boolean } = $props()
</script>

<div class={['beside', { before }]} aria-hidden="true">
  <header class={s.state}>
    {#if phone.current}<span class="menu"><Menu /></span>{/if}
    <AgentMark agent={s.agent} color={s.color} state={s.state} />
    <div>
      <b><span>{s.title || s.windowName}</span></b>
      <small>{#if sessions.several}<HostIcon host={s.host} small />{sessions.on(s.host)?.label} {/if}<SquareTerminal />{windowPlace(s.tmuxSessionName || s.tmuxSession, s.windowIndex)}</small>
    </div>
  </header>
  <p>{says(s).text}</p>
  <div class={['pill', { tall: prefs.promptBox === 'traditional' }]}></div>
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
  p { display: flex; flex: 1; flex-direction: column; justify-content: flex-end; min-height: 0; width: 100%; max-width: 54rem; margin-inline: auto; padding: 0.9rem 1.25rem 1rem; overflow: hidden; line-height: 1.45; overflow-wrap: anywhere; mask: linear-gradient(transparent, #000 4rem); }
  .pill { flex: none; width: calc(100% - 3rem); max-width: 51rem; height: 3rem; margin: 0.25rem auto calc(var(--foot) - 3.25rem); border-radius: 1.5rem; background: color-mix(in srgb, var(--text) 7%, var(--page)); }
  .tall { height: 6.25rem; margin-bottom: calc(var(--foot) - 6.25rem); border: 1px solid var(--edge); border-radius: 20px; background: var(--solid); }
  @media (max-width: 50rem) {
    header { gap: 0.4rem; padding-inline: 0.75rem 0.5rem; }
    header :global(.mark) { width: 1.75rem; height: 1.75rem; border-radius: 9px; }
    b { font-size: 1rem; }
    p { padding-inline: 0.9rem; }
  }
</style>
