<script lang="ts">
  import { File } from '@lucide/svelte'

  /** A file that went with a prompt and has no picture. */
  let { name }: { name: string } = $props()
</script>

<span title={name}><File /><b>{name}</b></span>

<style>
  span { display: inline-flex; align-items: center; gap: 0.4rem; max-width: 100%; padding: 0.15rem 0.6rem; border: 1px solid var(--edge); border-radius: 8px; font-size: 0.875rem; }
  span :global(svg) { flex: none; width: 1rem; height: 1rem; }
  b { overflow: hidden; font-weight: 400; text-overflow: ellipsis; white-space: nowrap; }
</style>
