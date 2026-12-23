<script lang="ts">
  import { MessagesSquare, SquareTerminal } from '@lucide/svelte'
  import { windowKey } from './lib/hosts'
  import type { Session } from './lib/types'

  // Two views of one tmux window. They replace each other in the history, so
  // that Back leaves both
  let { session, view }: { session: Session; view: 'chat' | 'terminal' } = $props()

  function swap(event: MouseEvent & { currentTarget: HTMLAnchorElement }) {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.button) return
    event.preventDefault()
    location.replace(event.currentTarget.href)
  }
</script>

{#if session.windowId}
  <div class="switch" role="group" aria-label="View">
    <a href="#/s/{encodeURIComponent(session.id)}" aria-current={view === 'chat' ? 'true' : undefined} title="The conversation (Alt T)" onclick={swap}><MessagesSquare /><span>Chat</span></a>
    <a href="#/t/{windowKey(session.windowId)}" aria-current={view === 'terminal' ? 'true' : undefined} title="The terminal it runs in (Alt T)" onclick={swap}><SquareTerminal /><span>Terminal</span></a>
  </div>
{/if}

<style>
  .switch { display: flex; flex: none; gap: 2px; padding: 3px; border: 1px solid var(--edge); border-radius: 12px; background: var(--well); }
  a { position: relative; display: inline-flex; align-items: center; gap: 0.4rem; min-height: 1.9rem; padding: 0 0.7rem; border-radius: 9px; color: var(--quiet); font-size: 0.92rem; text-decoration: none; transition: background 0.15s, color 0.15s; }
  a:hover { color: var(--text); }
  a[aria-current] { background: var(--raised); box-shadow: 0 1px 3px oklch(0 0 0 / 0.25); color: var(--text); }
  a[aria-current] :global(svg) { color: var(--link); }
  @media (max-width: 50rem) {
    a { justify-content: center; width: 2.25rem; padding: 0; }
    a::after { content: ''; position: absolute; inset: -0.35rem 0; }
    span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  }
</style>
