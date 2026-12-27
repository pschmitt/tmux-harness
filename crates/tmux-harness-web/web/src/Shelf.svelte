<!-- The conversations that were put aside, under those that are open. -->
<script lang="ts">
  import { ChevronRight, LoaderCircle, Pin } from '@lucide/svelte'
  import { slide } from 'svelte/transition'
  import AgentMark from './AgentMark.svelte'
  import { context } from './lib/menu.svelte'
  import { shelfMenu } from './lib/menus'
  import { motion } from './lib/prefs.svelte'
  import { sessions } from './lib/sessions.svelte'
  import { shelf, ShelfIcon } from './lib/shelf.svelte'
  import { ago, shortPath } from './lib/timeline'

  /** `now` in Unix seconds. */
  let { now }: { now: number } = $props()
</script>

{#if shelf.all.length}
  <section aria-label="Shelf">
    <h2><button class="plain" aria-expanded={shelf.shown} onclick={() => shelf.toggle()}><ShelfIcon />Shelf<small>{shelf.all.length}</small><ChevronRight class="turn" /></button></h2>
    {#if shelf.shown}
      <div transition:slide={{ duration: motion(200) }}>
        {#each shelf.all as s (s.id)}
          {const busy = $derived(shelf.busy.includes(s.id))}
          <button class="plain shelved" aria-busy={busy} disabled={busy} title="Go on with it, in a new window in {s.tmuxSession}" onclick={() => void shelf.resume(s.id)} {@attach context(() => shelfMenu(s))}>
            <AgentMark agent={s.agent} color={s.color} />
            <span class="title">{s.title}</span>
            <span class="when">{#if busy}<LoaderCircle class="spin" />{:else}{#if s.pinned}<Pin aria-label="Pinned" />{/if}{#if s.host}<b>{sessions.on(s.host)?.label}</b>{/if}{ago(s.shelvedAt, now)}{/if}</span>
            <span class="where">{shortPath(s.cwd)}</span>
          </button>
        {/each}
      </div>
    {/if}
  </section>
{/if}

<style>
  section { margin-top: var(--shelf-gap, 0.3rem); }
  h2 { margin: 0 0 0.2rem; padding: 0; font-size: 0.88rem; line-height: 1.3; letter-spacing: 0; }
  h2 button { width: 100%; justify-content: flex-start; gap: 0.5rem; min-height: 2.25rem; padding: 0.35rem var(--shelf-inset, 0.6rem); color: var(--quiet); font-size: inherit; font-weight: 700; }
  h2 small { margin-left: auto; font-weight: 400; }
  h2 :global(svg) { width: 1.1rem; height: 1.1rem; }
  h2 :global(.turn) { transition: rotate 0.2s; }
  h2 [aria-expanded='true'] :global(.turn) { rotate: 90deg; }
  .shelved {
    display: grid; grid-template-columns: auto minmax(0, 1fr) auto; column-gap: 0.75rem; align-items: center; width: 100%; min-height: 2.75rem;
    padding: 0.4rem var(--shelf-inset, 0.6rem); border-radius: 13px; color: inherit; font-weight: 400; line-height: 1.3; text-align: left; -webkit-touch-callout: none; user-select: none;
  }
  .shelved :global(.mark) { grid-row: 1 / 3; width: 1.75rem; height: 1.75rem; border-radius: 9px; opacity: 0.75; }
  .title { font-weight: 600; }
  .title, .where { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .when, .where { color: var(--quiet); font-size: 0.875rem; }
  .where { grid-column: 2 / -1; }
  .when { display: flex; align-items: center; gap: 0.45rem; white-space: nowrap; }
  .when b { padding: 0.05rem 0.45rem; border-radius: 7px; background: color-mix(in oklab, var(--link) 16%, transparent); color: var(--text); font-weight: 600; }
</style>
