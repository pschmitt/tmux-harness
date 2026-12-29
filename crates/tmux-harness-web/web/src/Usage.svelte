<script lang="ts">
  import { TimerReset } from '@lucide/svelte'
  import UsageBars from './UsageBars.svelte'
  import Meters from './Meters.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import { account } from './lib/controls'
  import { sessions } from './lib/sessions.svelte'
  import { context } from './lib/menu.svelte'
  import { agentMenu } from './lib/menus'
  import { prefs } from './lib/prefs.svelte'
  import { program } from './lib/programs'
  import { savedText } from './lib/resets'
  import { accounts, meters } from './lib/usage'
  import { usage } from './lib/usage.svelte'

  /** `compact`: one line for each account, and a tap opens all of them. `strip`: small cards side by side, which say when a limit resets once it is close. */
  let { compact = false, strip = false }: { compact?: boolean; strip?: boolean } = $props()

  /** All together: cards that stand side by side would leave holes. */
  let open = $state(false)
  function toggle(event: MouseEvent) {
    event.preventDefault()
    open = !open
  }

  const kind = (id: string) => ['claude', 'codex', 'opencode', 'agy'].find((k) => id === k || id.startsWith(`${k}-`)) ?? id
  const names: Record<string, string> = { claude: 'Claude', codex: 'Codex', opencode: 'OpenCode', agy: 'Antigravity' }
  let each = $derived(
    sessions.hosts.flatMap((host) =>
      (usage.byHost[host.name] ?? [])
        .filter((u) => meters(u).length && (host.link === 'live' || (!host.name && sessions.link !== 'live')))
        .map((u) => {
          const one = usage.agent(host.name, u.agentId) ?? sessions.all.find((s) => s.host === host.name && account(s) === u.agentId)
          return { key: `${host.name}/${u.agentId}`, host: host.name, usage: u, label: one?.label ?? names[u.agentId] ?? u.agentId, color: one?.color ?? program(kind(u.agentId)).color, on: host.label }
        }),
    ),
  )
  let cards = $derived(accounts(each).map(({ best, all }, _, found) => {
    const on = all.map((c) => c.on).join(', ')
    // Only a computer that is connected to the agent's server tells of saved resets
    const keeper = best.usage.resets ? best : (all.find((c) => c.usage.resets) ?? best)
    // Where it is matters only when another computer has another account
    return { ...best, usage: { ...best.usage, resets: keeper.usage.resets }, keeper: keeper.host, on: found.filter((f) => f.best.usage.agentId === best.usage.agentId).length > 1 ? on : '', title: sessions.several ? `On ${on}` : undefined }
  }))
</script>

{#if cards.length}
  <section aria-label="Usage limits" class={{ compact, strip }}>
    {#each cards as card (card.key)}
      {#snippet name()}
        <ProgramIcon of={kind(card.usage.agentId)} />{card.label}{#if card.on}<small>{card.on}</small>{/if}{#if compact && card.usage.resets?.available}<span class="saved" title={savedText(card.usage.resets)}><TimerReset />{card.usage.resets.available}</span>{/if}
      {/snippet}
      {#if compact}
        <details {open} title={card.title} style:--agent={card.color} {@attach context(() => agentMenu(card.host, card.usage.agentId, card.label))}>
          <summary onclick={toggle}>{@render name()}<span class="now">{#if prefs.usage === 'text'}{meters(card.usage).map((m) => `${m.short} ${m.percent}%`).join(' · ')}{:else}<UsageBars usage={card.usage} style={prefs.usage} numbers={prefs.usageNumbers} />{/if}</span></summary>
          <div class="full"><Meters usage={card.usage} host={card.keeper} /></div>
        </details>
      {:else}
        <article title={card.title} style:--agent={card.color} {@attach context(() => agentMenu(card.host, card.usage.agentId, card.label))}>
          <h3>{@render name()}</h3>
          <Meters usage={card.usage} host={card.keeper} />
        </article>
      {/if}
    {/each}
  </section>
{/if}

<style>
  section { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(19rem, 100%), 1fr)); gap: 0.75rem; }
  .compact { gap: 0; }
  article, details { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); font-size: 0.88rem; line-height: 1.3; }
  article { border: 1px solid var(--edge); border-radius: 14px; background: var(--solid); }
  /* A meter is a line, and the lines share their columns */
  article, .full { display: grid; grid-template-columns: auto minmax(2rem, 1fr) auto auto; align-content: start; align-items: center; gap: 0.2rem 0.6rem; padding: 0.55rem 0.8rem; }
  section :global(.meter) { display: grid; grid-column: 1 / -1; grid-template-columns: subgrid; align-items: center; white-space: nowrap; }
  section :global(.meter > *) { grid-row: 1; }
  section :global(.meter > span) { grid-column: 1; }
  section :global(.meter > .track) { grid-column: 2; margin: 0; }
  section :global(.meter > b) { grid-column: 3; text-align: right; }
  section :global(.meter > small) { grid-column: 4; }
  section :global(p) { grid-column: 1 / -1; }
  .strip { grid-template-columns: repeat(auto-fit, minmax(13rem, 1fr)); }
  .strip article { grid-template-columns: auto minmax(2rem, 1fr) auto; }
  .strip :global(.meter > small) { grid-row: 2; grid-column: 2 / -1; }
  .strip :global(.meter.done > small) { display: none; }
  h3, summary { display: flex; align-items: center; gap: 0.5rem; font-size: 0.95rem; }
  h3 { grid-column: 1 / -1; }
  h3 :global(svg), summary :global(svg) { flex: none; width: 1rem; height: 1rem; }
  small { margin-left: auto; color: var(--quiet); font-weight: 400; }
  summary { min-height: 36px; padding: 0 0.65rem; border-radius: 10px; font-weight: 650; white-space: nowrap; cursor: pointer; list-style: none; }
  @media (hover: hover) { summary:hover { background: var(--well); } }
  summary::-webkit-details-marker { display: none; }
  /* The computers are in the title too: they give way first, then the bars */
  summary small { flex: 0 100 auto; min-width: 0; margin-left: 0; overflow: hidden; text-overflow: ellipsis; }
  .saved { display: inline-flex; flex: none; align-items: center; gap: 0.2rem; color: var(--quiet); font-size: 0.875rem; font-weight: 400; }
  .now { flex: 0 1 auto; min-width: 0; margin-left: auto; color: var(--quiet); font-weight: 400; font-variant-numeric: tabular-nums; }
  /* Two lines for each limit: what it is and until when, then how much, so that all bars are of one length */
  .full { grid-template-columns: minmax(0, 1fr) 2.7rem; gap: 0.75rem 0.6rem; padding: 0.3rem 0.65rem 1.25rem; }
  .full :global(.meter) { row-gap: 0.3rem; }
  .full :global(.meter > small) { grid-column: 1 / -1; justify-self: end; margin: 0; }
  .full :global(.meter > :is(.track, b)) { grid-row: 2; }
  .full :global(.meter > .track) { grid-column: 1; }
  .full :global(.meter > b) { grid-column: 2; line-height: 1; }
</style>
