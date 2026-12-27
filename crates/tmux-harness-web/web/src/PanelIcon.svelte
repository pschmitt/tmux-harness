<script lang="ts">
  import { FileDiff, FileText, Image, ListChecks, ScrollText } from '@lucide/svelte'
  import type { PanelKind } from './lib/types'

  let { kind }: { kind: PanelKind } = $props()
  let Icon = $derived({ log: ScrollText, diff: FileDiff, image: Image, file: FileText, progress: ListChecks }[kind] ?? ScrollText)
</script>

<span class={['kind', kind]}><Icon /></span>
