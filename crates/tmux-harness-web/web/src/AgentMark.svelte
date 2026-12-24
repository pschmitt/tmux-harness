<script lang="ts">
  import ProgramIcon from './ProgramIcon.svelte'
  import { program } from './lib/programs'

  /** `agent` is the kind, which has the logo; the colour tells its accounts apart. */
  let { agent, color }: { agent: string; color?: string } = $props()
</script>

<span class="mark" style:--agent={color ?? program(agent).color} aria-hidden="true"><ProgramIcon of={agent} /></span>

<style>
  .mark { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: grid; place-items: center; flex: none; width: 2.4rem; height: 2.4rem; border-radius: 13px; background: color-mix(in oklab, var(--agent, var(--link)) 24%, var(--solid)); }
</style>
