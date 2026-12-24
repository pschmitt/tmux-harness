<script lang="ts">
  import { Bot, Brain, FileText, Globe, Pencil, Search, SquareTerminal, Wrench } from '@lucide/svelte'
  import type { Sort } from './lib/work'

  let { sort }: { sort: Sort } = $props()
  const icons = { command: SquareTerminal, yours: SquareTerminal, edit: Pencil, read: FileText, search: Search, web: Globe, agent: Bot, other: Wrench, thinking: Brain }
  let Icon = $derived(icons[sort])
</script>

<Icon />
