<!-- What is there while something is dragged: the conversation at the pointer and the tmux
     sessions to drop it on. Also keeps a file that is dropped beside a target from replacing the page. -->
<script lang="ts">
  import StateIcon from './StateIcon.svelte'
  import { moving } from './lib/move.svelte'

  let drag = $derived(moving.drag)
  let all = $derived(drag ? moving.of(drag.session.host) : [])
  let others = $derived(all.filter((t) => t.id !== drag?.session.tmuxSession))
  let says = $derived.by(() => {
    if (!drag) return ''
    if (drag.elsewhere) return 'Only within its host'
    const to = all.find((t) => t.id === drag.drop?.tmuxSession)
    return to && to.id !== drag.session.tmuxSession ? `To ${to.name}` : ''
  })

  // Above the pointer, so that it hides no target below it, and never past an edge
  let width = $state(0)
  let screen = $state(0)
  let left = $derived(Math.max(0, Math.min(drag?.x ?? 0, screen - width - 20)))

  // First in line: what takes files says so afterwards
  function refuse(event: DragEvent) {
    if (!event.dataTransfer?.types.includes('Files')) return
    event.preventDefault()
    if (event.type !== 'drop') event.dataTransfer.dropEffect = 'none'
  }
</script>

<svelte:window bind:innerWidth={screen} ondragentercapture={refuse} ondragovercapture={refuse} ondropcapture={refuse} />

{#if drag}
  <div class="targets">
    {#if others.length}
      <span>Move to tmux session</span>
      {#each others as t (t.id)}
        <div class={{ chip: true, over: drag.drop?.tmuxSession === t.id }} data-tmux={t.id}>{t.name}</div>
      {/each}
    {:else}
      <span>No other tmux session on this host</span>
    {/if}
  </div>
  <div class={["ghost", drag.session.state, { refused: drag.elsewhere }]} style:translate="{left}px {drag.y}px" bind:offsetWidth={width} aria-hidden="true">
    <StateIcon state={drag.session.state} label="" />
    <b>{drag.session.title || drag.session.windowName}</b>
    {#if says}<small>{says}</small>{/if}
  </div>
{/if}

<style>
  .targets { position: fixed; bottom: max(1rem, env(safe-area-inset-bottom)); left: 50%; z-index: 5; display: flex; flex-wrap: wrap; align-items: center; justify-content: center; gap: 0.5rem; width: max-content; max-width: calc(100vw - 2rem); max-height: 40dvh; overflow-y: auto; padding: 0.6rem 0.6rem 0.6rem 1rem; translate: -50% 0; border: 1px solid var(--edge); border-radius: 22px; background: var(--solid); box-shadow: var(--shadow); }
  /* Over the board, which the list is beside */
  @media (min-width: 50.0625rem) { .targets { left: calc(50% + var(--list) / 2 + 0.375rem); max-width: calc(100vw - var(--list) - 4rem); } }
  .targets span { margin-right: 0.35rem; color: var(--quiet); font-size: 0.9rem; }
  .chip { display: grid; place-items: center; min-width: 6rem; min-height: 2.75rem; padding: 0 1rem; border: 2px dashed var(--edge); border-radius: 14px; font-weight: 650; overflow-wrap: anywhere; }
  .over { border-color: var(--link); background: color-mix(in oklab, var(--link) 20%, transparent); }
  .ghost { position: fixed; top: 0; left: 0; z-index: 6; display: flex; align-items: center; gap: 0.6rem; max-width: min(20rem, 70vw); margin-left: 0.6rem; transform: translateY(calc(-100% - 1.8rem)); padding: 0.5rem 0.9rem; border: 1px solid var(--state, var(--edge)); border-radius: 14px; background: var(--raised); box-shadow: var(--shadow); pointer-events: none; }
  .ghost b { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ghost small { flex: none; color: var(--link); font-weight: 650; white-space: nowrap; }
  .refused { opacity: 0.75; }
  .refused small { color: var(--failed); }
  :global(html.dragging), :global(html.dragging *) { cursor: grabbing !important; user-select: none; }
  /* A drag of the mouse must not select what it starts on */
  :global([data-takes-files]) { -webkit-touch-callout: none; user-select: none; }
  :global([data-receiving]) { outline: 2px dashed var(--link); outline-offset: -2px; }
  :global([data-receiving])::after { content: 'Drop to attach'; position: absolute; z-index: 1; inset: 0; display: grid; place-content: center; border-radius: inherit; background: color-mix(in oklab, var(--ground) 82%, transparent); color: var(--link); font-weight: 650; pointer-events: none; }
</style>
