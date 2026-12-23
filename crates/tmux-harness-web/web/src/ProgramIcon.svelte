<script lang="ts">
  import { program } from './lib/programs'

  let { of }: { of: string } = $props()
  let icon = $derived(program(of))
</script>

<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true" style:--brand={icon.color}><path d={icon.path} fill-rule={icon.rule} /></svg>

<style>
  /* The brand's colour, moved towards the text's so that it shows on any theme */
  svg { width: 1.3rem; height: 1.3rem; color: var(--agent-ink, color-mix(in oklab, var(--brand, var(--text)) 75%, var(--text))); }
</style>
