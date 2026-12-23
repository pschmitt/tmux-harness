<script lang="ts">
  import type { State } from './lib/types'

  let { name, color, phase }: { name: string; color?: string; phase?: State } = $props()
</script>

<!-- The ring turns while the agent works and beats while it waits for an answer -->
<span class={["mark", phase]} style:--agent={color} aria-hidden="true"><b>{name.slice(0, 1).toUpperCase()}</b></span>

<style>
  .mark { position: relative; display: grid; place-items: center; flex: none; width: 2.4rem; height: 2.4rem; border-radius: 13px; isolation: isolate; overflow: hidden; background: color-mix(in oklab, var(--state, var(--quiet)) 45%, transparent); }
  .mark::before { content: ''; position: absolute; inset: -50%; z-index: -2; background: var(--state, transparent); }
  .mark::after { content: ''; position: absolute; inset: 2px; z-index: -1; border-radius: 11px; background: color-mix(in oklab, var(--agent, var(--link)) 24%, var(--solid)); }
  .working::before { background: conic-gradient(transparent 25%, var(--state)); animation: turn 1.5s linear infinite; }
  .waiting::before { animation: beat 1.3s ease-in-out infinite; }
  b { color: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); font-size: 1.05rem; line-height: 1; }
  @keyframes turn { to { rotate: 1turn; } }
  @keyframes beat { 50% { opacity: 0.25; } }
</style>
