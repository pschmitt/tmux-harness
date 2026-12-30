<script lang="ts">
  import { CloudOff, Pencil, RotateCw, X } from '@lucide/svelte'
  import AgentMark from './AgentMark.svelte'
  import { nameOf } from './lib/folders'
  import { sessions } from './lib/sessions.svelte'
  import { draft } from './lib/start.svelte'
  import { starts } from './lib/starts.svelte'
  import { shortPath } from './lib/timeline'

  /** The conversations that wait to be started, on the start page. */
  let { onedit }: { onedit: (host: string, agent: string) => void } = $props()

  function edit(id: string) {
    const back = starts.take(id)
    if (!back) return
    // Not over what is being written
    draft.text = [draft.text.trim(), back.text].filter(Boolean).join('\n')
    onedit(back.host, back.agentId)
  }
</script>

{#if starts.entries.length}
  <section aria-label="Not started yet">
    <h2><CloudOff />Not started yet</h2>
    <ul>
      {#each starts.entries as s (s.id)}
        {const busy = $derived(starts.busy.includes(s.id))}
        <li>
          <AgentMark agent={s.agent} color={s.color} />
          <b>{s.text || `${s.label} in ${nameOf(s.cwd)}`}</b>
          <small class={{ problem: s.state !== 'waiting' }}>
            {#if busy}Starting
            {:else if s.state === 'failed'}Not started. {s.note}
            {:else if s.state === 'unsure'}It may have started. {s.note}
            {:else}<CloudOff />Starts once {s.host ? `${sessions.on(s.host)?.label ?? s.host} is connected` : 'there is a connection'}{/if}
            {#if s.quick}<span>Quick chat with {s.label}</span>{:else}<span title={shortPath(s.cwd)}>{s.label} in {nameOf(s.cwd)}</span>{/if}
          </small>
          {#if !busy}
            <div>
              {#if s.state !== 'waiting'}<button class="plain" onclick={() => starts.retry(s.id)}><RotateCw />Start again</button>{/if}
              <button class="plain" onclick={() => edit(s.id)}><Pencil />Edit</button>
              <button class="plain" onclick={() => starts.drop(s.id)}><X />Discard</button>
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  </section>
{/if}

<style>
  section { margin-top: 1.1rem; }
  h2 :global(svg) { flex: none; width: 1.1rem; height: 1.1rem; }
  h2 { display: flex; align-items: center; gap: 0.5rem; margin-bottom: 0.35rem; color: var(--quiet); font-size: 0.93rem; font-weight: 650; letter-spacing: 0; }
  ul { display: grid; gap: 0.6rem; margin: 0; padding: 0; list-style: none; }
  li { display: grid; grid-template-columns: auto minmax(0, 1fr); column-gap: 0.75rem; align-items: center; padding: 0.7rem 0.8rem 0.35rem; border: 1px dashed var(--edge); border-radius: 16px; background: var(--solid); }
  li :global(.mark) { grid-row: 1 / 3; width: 2.25rem; height: 2.25rem; border-radius: 12px; }
  b { display: -webkit-box; overflow: hidden; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow-wrap: anywhere; }
  small { grid-column: 2; color: var(--quiet); font-size: 0.875rem; }
  small.problem { color: var(--failed); }
  small :global(svg) { width: 1rem; height: 1rem; margin-right: 0.35rem; vertical-align: -0.15rem; }
  small span { display: block; color: var(--quiet); }
  div { grid-column: 2; display: flex; flex-wrap: wrap; gap: 0.2rem; margin-left: -0.6rem; }
  div button { padding-inline: 0.6rem; }
</style>
