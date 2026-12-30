<script lang="ts">
  import { MessagesSquare, SquareTerminal } from '@lucide/svelte'
  import { hostOf, windowKey } from './lib/hosts'
  import { dial } from './lib/dial'
  import { native } from './lib/native.svelte'
  import { getReady } from './lib/ready'
  import { sessions } from './lib/sessions.svelte'
  import type { Session } from './lib/types'

  // Two views of one tmux window; the button has the icon of the other one. They replace each other in the history, so
  // that Back leaves both
  let { session, view, ready = false }: { session: Session; view: 'chat' | 'terminal'; ready?: boolean } = $props()

  /** The window whose terminal is to be at hand: not for the app's own, and not on a host that is away. */
  let next = $derived(ready && view === 'chat' && session.windowId && !native.terminals && sessions.on(hostOf(session.id))?.link === 'live' ? windowKey(session.windowId) : '')
  $effect(() => (next ? getReady(next) : undefined))
  /** It is about to be pressed. */
  const soon = () => { if (next) dial(next) }

  async function swap(event: MouseEvent & { currentTarget: HTMLAnchorElement }) {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.button) return
    event.preventDefault()
    const { href } = event.currentTarget
    if (view === 'chat' && (await native.terminal(session.windowId!))) return
    location.replace(href)
  }
</script>

{#if session.windowId}
  {#if view === 'chat'}
    <a href="#/t/{windowKey(session.windowId)}" aria-label="Terminal" title="Show terminal (Alt T)" onpointerenter={soon} onpointerdown={soon} onclick={swap}><SquareTerminal /></a>
  {:else}
    <a href="#/s/{encodeURIComponent(session.id)}" aria-label="Chat" title="Show chat (Alt T)" onclick={swap}><MessagesSquare /></a>
  {/if}
{/if}

<style>
  a { position: relative; display: grid; flex: none; place-content: center; width: 2.25rem; height: 2.25rem; border-radius: 12px; color: var(--link); transition: background 0.15s; }
  @media (hover: hover) and (pointer: fine) { a:hover { background: color-mix(in oklab, var(--quiet) 16%, transparent); } }
  a::after { content: ''; position: absolute; inset: -0.3rem; }
</style>
