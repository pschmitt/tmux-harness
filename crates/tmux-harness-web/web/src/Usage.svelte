<script lang="ts">
  import Meters from './Meters.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import { account } from './lib/controls'
  import { sessions } from './lib/sessions.svelte'
  import { meters } from './lib/usage'
  import { usage } from './lib/usage.svelte'

  const kind = (id: string) => ['claude', 'codex', 'opencode', 'agy'].find((k) => id === k || id.startsWith(`${k}-`)) ?? id
  const names: Record<string, string> = { claude: 'Claude', codex: 'Codex', opencode: 'OpenCode', agy: 'Antigravity' }
  // A running conversation knows what its account is called
  let cards = $derived(
    sessions.hosts.flatMap((host) =>
      (usage.byHost[host.name] ?? [])
        .filter((u) => meters(u).length && (!host.name || host.link === 'live'))
        .map((u) => {
          const one = sessions.all.find((s) => s.host === host.name && account(s) === u.agentId)
          return { key: `${host.name}/${u.agentId}`, usage: u, label: one?.label ?? names[u.agentId] ?? u.agentId, color: one?.color, on: sessions.several ? host.label : '' }
        }),
    ),
  )
</script>

{#if cards.length}
  <section aria-label="Usage limits">
    {#each cards as card (card.key)}
      <article style:--agent={card.color}>
        <h3><ProgramIcon of={kind(card.usage.agentId)} />{card.label}{#if card.on}<small>{card.on}</small>{/if}</h3>
        <Meters usage={card.usage} />
      </article>
    {/each}
  </section>
{/if}

<style>
  section { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(15rem, 100%), 1fr)); gap: 0.9rem; }
  article { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: grid; align-content: start; gap: 0.5rem; padding: 0.8rem 1rem; border: 1px solid var(--edge); border-radius: 16px; background: var(--solid); font-size: 0.92rem; }
  h3 { display: flex; align-items: center; gap: 0.5rem; font-size: 1rem; }
  h3 :global(svg) { flex: none; width: 1.1rem; height: 1.1rem; }
  h3 small { margin-left: auto; color: var(--quiet); font-weight: 400; }
</style>
