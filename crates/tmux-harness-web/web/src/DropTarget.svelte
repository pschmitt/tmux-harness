<script lang="ts">
  import { ImageUp } from '@lucide/svelte'
  import type { Tray } from './lib/uploads.svelte'

  // Takes files dropped anywhere on the element it is in
  let { tray }: { tray: Tray } = $props()
  let mark: HTMLElement
  let over = $state(false)

  const files = (event: DragEvent) => !!event.dataTransfer?.types.includes('Files')
  const inside = (event: DragEvent) => mark.parentElement!.contains(event.target as Node)

  /** Also holds a file that misses, which must not replace the page. */
  function drag(event: DragEvent) {
    if (!files(event)) return
    event.preventDefault()
    over = inside(event)
    // A row elsewhere that takes files of its own has said so already
    const target = event.target instanceof Element ? event.target : (event.target as Node).parentElement
    if (!target?.closest('[data-takes-files]')) event.dataTransfer!.dropEffect = over ? 'copy' : 'none'
  }
  /** Nothing comes next: the drag left the window. */
  function leave(event: DragEvent) {
    if (!event.relatedTarget) over = false
  }
  function drop(event: DragEvent) {
    over = false
    if (!files(event)) return
    event.preventDefault()
    if (inside(event)) tray.add(event.dataTransfer!.files)
  }
</script>

<svelte:window ondragenter={drag} ondragover={drag} ondragleave={leave} ondrop={drop} />
<div bind:this={mark} class={{ over }} aria-hidden="true">
  {#if over}<p><ImageUp />Drop to attach to the prompt</p>{/if}
</div>

<style>
  div { position: absolute; z-index: 10; inset: 0; display: none; pointer-events: none; }
  div.over { display: grid; place-content: center; margin: 0.6rem; border: 2px dashed var(--link); border-radius: 22px; background: color-mix(in oklab, var(--ground) 82%, transparent); }
  p { display: flex; flex-direction: column; align-items: center; gap: 0.75rem; color: var(--link); font-size: 1.1rem; font-weight: 650; }
  p :global(svg) { width: 2.5rem; height: 2.5rem; }
</style>
