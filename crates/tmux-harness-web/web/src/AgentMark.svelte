<script lang="ts">
  import type { State } from './lib/types'
  import ProgramIcon from './ProgramIcon.svelte'

  /** `agent` is the kind, which has the logo; the colour tells its accounts apart. */
  let { agent, color, phase }: { agent: string; color?: string; phase?: State } = $props()
</script>

<!-- The ring turns while the agent works and beats while it waits for an answer -->
<span class={["mark", phase]} style:--agent={color} aria-hidden="true"><ProgramIcon of={agent} /></span>

<style>
  .mark { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); position: relative; display: grid; place-items: center; flex: none; width: 2.4rem; height: 2.4rem; border-radius: 13px; isolation: isolate; overflow: hidden; background: color-mix(in oklab, var(--state, var(--quiet)) 45%, transparent); }
  .mark::before { content: ''; position: absolute; inset: -50%; z-index: -2; background: var(--state, transparent); }
  .mark::after { content: ''; position: absolute; inset: 2px; z-index: -1; border-radius: 11px; background: color-mix(in oklab, var(--agent, var(--link)) 24%, var(--solid)); }
  .working::before { background: conic-gradient(transparent 25%, var(--state)); animation: turn 1.5s linear infinite; }
  .waiting::before { animation: beat 1.3s ease-in-out infinite; }
  @keyframes turn { to { rotate: 1turn; } }
  @keyframes beat { 50% { opacity: 0.25; } }
</style>
