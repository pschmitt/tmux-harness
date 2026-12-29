<!-- To which other computer a conversation goes, and what stays behind. -->
<script lang="ts">
  import { ArrowLeft, ArrowRight } from '@lucide/svelte'
  import HostIcon from './HostIcon.svelte'
  import { reason } from './lib/api'
  import { hops, type Movable, type Plan } from './lib/hop.svelte'
  import { sessions } from './lib/sessions.svelte'

  /** `closed`: it has no window. */
  let { session, closed, asking = $bindable(), ondone }: { session: Movable; closed?: 'shelved' | 'recorded'; asking: boolean; ondone: () => void } = $props()
  let open = $state(false)
  /** The project's git state goes along. */
  let along = $state(true)

  let others = $derived(sessions.hosts.filter((h) => h.name !== session.host))
  let to = $state.raw<string>()
  let plan = $state.raw<Plan>()
  let problem = $state.raw('')
  let busy = $state.raw(false)
  let place = $derived(sessions.on(to ?? '')?.label ?? to)
  $effect(() => { asking = to !== undefined })

  async function pick(name: string) {
    to = name
    plan = undefined
    along = true
    await look(name)
  }

  async function look(name: string) {
    problem = ''
    const wanted = along
    try {
      const found = await hops.plan(session, name, !!closed, !wanted)
      // Left, or switched meanwhile
      if (to !== name || along !== wanted) return
      if (found.notes.length) plan = found
      else await go()
    } catch (error) {
      if (to === name) problem = reason(error)
    }
  }

  async function go() {
    busy = true
    try {
      await hops.start(session, to!, plan?.notes.map((n) => n.code) ?? [], !!closed, open, !along)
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
  {#if closed === 'shelved'}<p class="quiet">It goes from this shelf to the one there.</p>
  {:else if closed}<label class="open"><input type="checkbox" bind:checked={open} />Open it there</label>{/if}
  <div class="list">
    {#each others as h (h.name)}
      <button disabled={h.link !== 'live'} onclick={() => pick(h.name)}><HostIcon host={h.name} /><b>{h.label}</b>{#if h.link !== 'live'}<small>Not connected</small>{/if}</button>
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
            {#each note.items ?? [] as item (item)}<code>{item}</code>{/each}
          {:else if note.items?.length}
            <details><summary>{note.items.length === 1 ? 'Show it' : 'Show them'}</summary>{#each note.items as item, n (n)}<code>{item}</code>{/each}</details>
          {/if}
        </li>
      {/each}
    </ul>
    {#if plan.tree}<label class="open"><input type="checkbox" bind:checked={along} disabled={busy} onchange={() => look(to!)} />Take the project's changes along</label>{/if}
    {#if plan.busy}<p class="quiet">The agent finishes its turn first.</p>{/if}
  {/if}
  <div class="actions">
    <button onclick={() => (to = undefined)}><ArrowLeft />Back</button>
    {#if plan}<button class="primary" disabled={busy || (!!plan.tree && (plan.tree === 'goes') !== along)} onclick={go}><ArrowRight />{plan.clone ? 'Clone and move' : 'Move'}</button>{/if}
  </div>
{/if}

<style>
  h3 { margin: 1.1rem 0 0.5rem; color: var(--quiet); font-size: 0.9rem; font-weight: 600; }
  .list { display: grid; gap: 0.4rem; }
  .list button { justify-content: flex-start; min-height: 2.75rem; text-align: left; }
  .list b { flex: 1; font-weight: inherit; overflow-wrap: anywhere; }
  .open { display: flex; align-items: center; gap: 0.6rem; min-height: 2.75rem; margin-bottom: 0.4rem; cursor: pointer; }
  .open input { width: 1.15rem; height: 1.15rem; accent-color: var(--link); }
  p.quiet { margin: 0 0 0.6rem; }
  small { color: var(--quiet); font-size: 0.86rem; font-weight: 400; white-space: nowrap; }
  ul { display: grid; gap: 0.75rem; max-height: 50dvh; margin: 0; padding: 0; overflow-y: auto; list-style: none; }
  li { padding: 0.7rem 0.9rem; border: 1px solid var(--edge); border-radius: 14px; overflow-wrap: anywhere; }
  details { margin-top: 0.35rem; }
  summary { min-height: 2rem; align-content: center; color: var(--link); cursor: pointer; }
  code { display: block; padding: 0.15rem 0; font-size: 0.86rem; }
  .actions button { min-height: 2.75rem; }
  .problem { color: var(--failed); overflow-wrap: anywhere; }
</style>
