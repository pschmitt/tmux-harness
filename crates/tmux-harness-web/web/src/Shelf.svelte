<!-- The conversations that were put aside, under those that are open. -->
<script lang="ts">
  import { LoaderCircle, Pin } from '@lucide/svelte'
  import HostIcon from './HostIcon.svelte'
  import { slide } from 'svelte/transition'
  import AgentMark from './AgentMark.svelte'
  import FoldHead from './FoldHead.svelte'
  import MoveBar from './MoveBar.svelte'
  import { hops } from './lib/hop.svelte'
  import { context } from './lib/menu.svelte'
  import { shelfMenu } from './lib/menus'
  import { motion } from './lib/prefs.svelte'
  import { sessions } from './lib/sessions.svelte'
  import { shelf, ShelfIcon } from './lib/shelf.svelte'
  import { ago, shortPath } from './lib/timeline'

  /** `now` in Unix seconds. */
  let { now }: { now: number } = $props()
  /** One on its way to another computer is in sight also while it is folded. */
  let shown = $derived(shelf.shown ? shelf.all : shelf.all.filter((s) => hops.moving(s)))

  let box = $state<HTMLElement>()
  let had = shelf.all.length
  $effect(() => {
    const came = shelf.all.length > had
    had = shelf.all.length
    // It takes the one that drops into it
    if (came && motion(1)) box?.querySelector('svg')?.animate([{}, { transform: 'translateY(3px) scale(1.35, 1.15)', color: 'var(--link)' }, { transform: 'translateY(-1px) scale(0.95, 1.05)' }, {}], { duration: 420, delay: 300, easing: 'ease-out' })
  })
</script>

{#if shelf.all.length}
  <section aria-label="Shelf" data-shelf bind:this={box}>
    <FoldHead open={shelf.shown} count={shelf.all.length} onclick={() => shelf.toggle()}><ShelfIcon />Shelf</FoldHead>
    {#if shown.length}
      <div transition:slide={{ duration: motion(200) }}>
        {#each shown as s (s.id)}
          {const busy = $derived(shelf.busy.includes(s.id))}
          {const moving = $derived(hops.moving(s))}
          <!-- Its menu has to open while it moves, so it is not disabled then -->
          <button class="plain shelved" transition:slide={{ duration: motion(250) }} aria-busy={busy} aria-disabled={!!moving} disabled={busy} title={moving ? `On its way to ${moving.to}` : `Go on with it, in a new window in ${s.tmuxSession}`} onclick={() => { if (!moving) void shelf.resume(s.id) }} {@attach context(() => shelfMenu(s))}>
            <AgentMark agent={s.agent} color={s.color} />
            <span class="title">{s.title}</span>
            <span class="when">{#if busy}<LoaderCircle class="spin" />{:else}{#if s.pinned}<Pin aria-label="Pinned" />{/if}{#if s.host}<b><HostIcon host={s.host} small />{sessions.on(s.host)?.label}</b>{/if}{ago(s.shelvedAt, now)}{/if}</span>
            {#if moving}<span class="going"><MoveBar {s} /></span>{:else}<span class="where">{shortPath(s.cwd)}</span>{/if}
          </button>
        {/each}
      </div>
    {/if}
  </section>
{/if}

<style>
  section { --state: var(--quiet); }
  .shelved {
    display: grid; grid-template-columns: auto minmax(0, 1fr) auto; column-gap: 0.75rem; align-items: center; width: 100%; min-height: 2.75rem;
    padding: 0.4rem var(--fold-inset, 0.6rem); border-radius: 13px; color: inherit; font-weight: 400; line-height: 1.3; text-align: left; -webkit-touch-callout: none; user-select: none;
  }
  .shelved :global(.mark) { grid-row: 1 / 3; width: 1.75rem; height: 1.75rem; border-radius: 9px; opacity: 0.75; }
  .title { font-weight: 600; }
  .title, .where { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .when, .where { color: var(--quiet); font-size: 0.875rem; }
  .where, .going { grid-column: 2 / -1; min-width: 0; font-size: 0.875rem; }
  .when { display: flex; align-items: center; gap: 0.45rem; white-space: nowrap; }
  .when b { padding: 0.05rem 0.45rem; border-radius: 7px; background: color-mix(in oklab, var(--link) 16%, transparent); color: var(--text); font-weight: 600; }
</style>
