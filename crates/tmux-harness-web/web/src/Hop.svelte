<!-- To which other computer a conversation goes, and what stays behind. -->
<script lang="ts">
  import { ArrowLeft, Monitor } from '@lucide/svelte'
  import { reason } from './lib/api'
  import { hops, size, type Plan } from './lib/hop.svelte'
  import { sessions } from './lib/sessions.svelte'
  import type { Session } from './lib/types'

  let { session, asking = $bindable(), ondone }: { session: Session; asking: boolean; ondone: () => void } = $props()

  let others = $derived(sessions.hosts.filter((h) => h.name !== session.host))
  let to = $state.raw<string>()
  let plan = $state.raw<Plan>()
  let problem = $state.raw('')
  let busy = $state.raw(false)
  let large = $state<string[]>([])
  let place = $derived(sessions.on(to ?? '')?.label ?? to)
  $effect(() => { asking = to !== undefined })

  async function pick(name: string) {
    to = name
    plan = undefined
    problem = ''
    large = []
    try {
      const found = await hops.plan(session, name)
      // Left meanwhile
      if (to !== name) return
      if (found.notes.length) plan = found
      else await go()
    } catch (error) {
      if (to === name) problem = reason(error)
    }
  }

  async function go() {
    busy = true
    try {
      await hops.start(session, to!, plan?.notes.map((n) => n.code) ?? [], $state.snapshot(large))
      ondone()
    } catch (error) {
      problem = reason(error)
      plan = undefined
    }
    busy = false
  }
</script>

{#if to === undefined}
  <h3>To another computer</h3>
  <div class="list">
    {#each others as h (h.name)}
      <button disabled={h.link !== 'live'} onclick={() => pick(h.name)}><Monitor /><b>{h.label}</b>{#if h.link !== 'live'}<small>Not connected</small>{/if}</button>
    {/each}
  </div>
{:else}
  <h3>To {place}</h3>
  {#if problem}
    <p class="problem" role="alert">{problem}</p>
  {:else if !plan}
    <p class="quiet" role="status">Looking at what goes along…</p>
  {:else}
    <ul>
      {#each plan.notes as note (note.code)}
        <li>
          {note.text}
          {#if note.code === 'folders'}
            {#each plan.folders.filter((f) => f.large) as f (f.path)}
              <label><input type="checkbox" value={f.path} bind:group={large} /><span>{f.path}</span><small>{size(f.bytes)}</small></label>
            {/each}
          {:else if note.items?.length}
            <details><summary>{note.items.length === 1 ? 'Show it' : 'Show them'}</summary>{#each note.items as item, n (n)}<code>{item}</code>{/each}</details>
          {/if}
        </li>
      {/each}
    </ul>
    {#if plan.busy}<p class="quiet">The agent finishes its turn first.</p>{/if}
  {/if}
  <div class="actions">
    <button onclick={() => (to = undefined)}><ArrowLeft />Back</button>
    {#if plan}<button class="primary" disabled={busy} onclick={go}>{plan.clone ? 'Clone and move' : 'Move'}</button>{/if}
  </div>
{/if}

<style>
  h3 { margin: 1.1rem 0 0.5rem; color: var(--quiet); font-size: 0.9rem; font-weight: 600; }
  .list { display: grid; gap: 0.4rem; }
  .list button { justify-content: flex-start; min-height: 2.75rem; text-align: left; }
  .list b { flex: 1; font-weight: inherit; overflow-wrap: anywhere; }
  small { color: var(--quiet); font-size: 0.86rem; font-weight: 400; white-space: nowrap; }
  ul { display: grid; gap: 0.75rem; max-height: 50dvh; margin: 0; padding: 0; overflow-y: auto; list-style: none; }
  li { padding: 0.7rem 0.9rem; border: 1px solid var(--edge); border-radius: 14px; overflow-wrap: anywhere; }
  details { margin-top: 0.35rem; }
  summary { min-height: 2rem; align-content: center; color: var(--link); cursor: pointer; }
  code { display: block; padding: 0.15rem 0; font-size: 0.86rem; }
  label { display: flex; align-items: center; gap: 0.6rem; min-height: 2.75rem; }
  label span { flex: 1; }
  .actions button { min-height: 2.75rem; }
  .problem { color: var(--failed); overflow-wrap: anywhere; }
</style>
