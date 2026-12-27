<script lang="ts">
  import ProgramIcon from './ProgramIcon.svelte'
  import StateIcon from './StateIcon.svelte'
  import { program } from './lib/programs'
  import type { State } from './lib/types'

  /** `agent` is the kind, which has the logo; the colour tells its accounts apart. `state` is a badge on it, none for idle. */
  let { agent, color, state }: { agent: string; color?: string; state?: State | null } = $props()
</script>

<span class="mark" style:--agent={color ?? program(agent).color} aria-hidden={!state || state === 'idle'}><ProgramIcon of={agent} />{#if state && state !== 'idle'}<span class="badge"><StateIcon {state} /></span>{/if}</span>

<style>
  .mark { position: relative; --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: grid; place-items: center; flex: none; width: 2.4rem; height: 2.4rem; border-radius: 13px; background: color-mix(in oklab, var(--agent, var(--link)) 24%, var(--solid)); }
  /* Cut out of what is behind the logo */
  .badge { position: absolute; right: -0.3rem; bottom: -0.3rem; display: grid; place-items: center; width: 1.1rem; height: 1.1rem; border-radius: 50%; background: var(--behind, var(--pane)); }
  @media (max-width: 50rem) { .badge { right: -0.15rem; } }
  .mark > .badge > :global(svg) { width: 0.85rem; height: 0.85rem; }
</style>
