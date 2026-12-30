<script lang="ts">
  import { Zap } from '@lucide/svelte'
  import StateIcon from './StateIcon.svelte'
  import type { Part } from './lib/sessions.svelte'

  /** Of a group in the lists of conversations. */
  let { part }: { part: Part } = $props()
</script>

{#if part === 'quick'}<Zap />{:else}<StateIcon state={part} label="" />{/if}
