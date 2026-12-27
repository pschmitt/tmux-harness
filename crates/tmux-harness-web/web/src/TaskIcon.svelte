<script lang="ts">
  import { Bot, Radio, SquareTerminal } from '@lucide/svelte'
  import type { Task } from './lib/types'

  let { kind }: { kind: Task['kind'] } = $props()
  let Icon = $derived({ agent: Bot, monitor: Radio, shell: SquareTerminal }[kind] ?? SquareTerminal)
</script>

<span class={['kind', kind]}><Icon /></span>
