<script lang="ts">
  import { ArrowDown, ArrowLeft, ArrowRight, ArrowRightToLine, ArrowUp, ClipboardPaste, CornerDownLeft, Delete, Keyboard, Menu } from '@lucide/svelte'
  import { ACTIONS, labelOf, type Act } from './lib/extrakeys'

  let { act }: { act: Act } = $props()

  const icons = { UP: ArrowUp, DOWN: ArrowDown, LEFT: ArrowLeft, RIGHT: ArrowRight, TAB: ArrowRightToLine, ENTER: CornerDownLeft, BKSP: Delete, paste: ClipboardPaste, 'toggle-keyboard': Keyboard, 'open-left-sidebar': Menu }
  /** Not where the layout gives it a label. */
  let Icon = $derived.by(() => {
    const name = act.action ?? (act.keys?.length === 1 ? act.keys[0]! : '')
    if (act.label !== (act.action ? ACTIONS[act.action] : labelOf(name))) return
    return icons[name as keyof typeof icons]
  })
</script>

{#if Icon}<Icon />{:else}{act.label}{/if}
