<script lang="ts">
  import { Menu } from '@lucide/svelte'
  import { phone } from './lib/layout'
  import { app } from './lib/menus'
  import { othersAsking } from './lib/next'
  import { seen } from './lib/seen.svelte'
  import { sessions } from './lib/sessions.svelte'

  /** Opens the sidebar on a phone. Counts who else needs the user while `current` is open; the start page shows those itself. */
  let { current }: { current?: string } = $props()
  let asking = $derived(current === undefined ? 0 : othersAsking(sessions.all, current).length)
  /** Answers not read yet, which only the sidebar lists. */
  let news = $derived(sessions.all.some((s) => s.id !== current && s.state === 'done' && seen.isNew(s)))
  let says = $derived(asking ? `: ${asking} need input` : news ? ': new answers' : '')
</script>

{#if phone.current}
  <button class="plain icon menu" aria-label="Sidebar{says}" title="Sidebar" aria-haspopup="dialog" onclick={() => app.sidebar()}>
    <Menu />{#if asking}<b>{asking}</b>{:else if news}<i></i>{/if}
  </button>
{/if}

<style>
  .menu, .menu:hover:not(:disabled) { border-color: transparent; background: none; }
  .menu { position: relative; flex: none; width: 2.75rem; height: 2.75rem; margin: 0 -0.25rem 0 -0.5rem; color: inherit; font-size: 1.2rem; }
  b { position: absolute; top: 0.15rem; right: 0.1rem; min-width: 1.1rem; padding: 0 0.25rem; border-radius: 999px; background: var(--waiting); color: var(--page); font-size: 0.75rem; font-weight: 700; line-height: 1.1rem; }
  i { position: absolute; top: 0.45rem; right: 0.45rem; width: 0.6rem; height: 0.6rem; border-radius: 50%; background: var(--done); }
</style>
