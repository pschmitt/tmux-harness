<script lang="ts">
  import { MessagesSquare, SquareTerminal } from '@lucide/svelte'
  import { windowKey } from './lib/hosts'
  import { native } from './lib/native.svelte'
  import type { Session } from './lib/types'

  // Two views of one tmux window; the button has the icon of the other one. They replace each other in the history, so
  // that Back leaves both
  let { session, view }: { session: Session; view: 'chat' | 'terminal' } = $props()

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
    <a href="#/t/{windowKey(session.windowId)}" aria-label="Terminal" title="Show its terminal (Alt T)" onclick={swap}><SquareTerminal /></a>
  {:else}
    <a href="#/s/{encodeURIComponent(session.id)}" aria-label="Chat" title="Show the chat (Alt T)" onclick={swap}><MessagesSquare /></a>
  {/if}
{/if}

<style>
  a { position: relative; display: grid; flex: none; place-content: center; width: 2.25rem; height: 2.25rem; border-radius: 12px; color: var(--link); transition: background 0.15s; }
  @media (hover: hover) and (pointer: fine) { a:hover { background: color-mix(in oklab, var(--quiet) 16%, transparent); } }
  a::after { content: ''; position: absolute; inset: -0.3rem; }
</style>
