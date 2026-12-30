<!-- The conversations in a sheet from below, over the one that is open: a finger pulls it up from the prompt box. -->
<script lang="ts">
  import { Plus } from '@lucide/svelte'
  import type { Snippet } from 'svelte'
  import CloseButton from './CloseButton.svelte'
  import HomeRow from './HomeRow.svelte'
  import StateIcon from './StateIcon.svelte'
  import { lift } from './lib/lift'
  import { motion } from './lib/prefs.svelte'
  import { grouped, sessions, stateLabel } from './lib/sessions.svelte'

  let { open = $bindable(), current, onnew, children }: { open: boolean; current: string; onnew: () => void; children?: Snippet } = $props()

  let box = $state<HTMLDialogElement>()
  /** What is in it stays until it is off the screen. */
  let there = $state(false)
  /** How far below its place a finger has it, px. */
  let pulled = $state<number>()
  let leaving: ReturnType<typeof setTimeout> | undefined
  let now = $state(Date.now())
  let groups = $derived(there ? grouped(sessions.all) : [])

  $effect(() => {
    if (!there) return
    now = Date.now()
    const timer = setInterval(() => (now = Date.now()), 1000)
    return () => clearInterval(timer)
  })
  $effect(() => {
    if (open) show()
    else if (box?.open && pulled === undefined) box.close()
  })
  function show() {
    clearTimeout(leaving)
    there = true
    if (box && !box.open) box.showModal()
  }
  /** A finger on the page pulls it up from below. */
  export function pull(far: number) {
    show()
    pulled = Math.max(0, (box?.offsetHeight ?? innerHeight) - far)
  }
  export function letGo(stay: boolean) {
    if (pulled === undefined) return
    if (stay) {
      pulled = undefined
      open = true
      return
    }
    // The rest of the way down, then away
    settling = true
    pulled = box!.offsetHeight
    leaving = setTimeout(() => box?.close(), motion(200))
  }
  let settling = $state(false)
  function closed() {
    clearTimeout(leaving)
    open = there = settling = false
    pulled = undefined
  }
  const down = lift({ way: 'down', move: (far) => (pulled = far), end: (done) => letGo(!done) })
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog
  bind:this={box} class={['window switcher', { pulled: pulled !== undefined && !settling, settling }]} aria-labelledby="switcher" tabindex="-1"
  style:translate={pulled === undefined ? undefined : `0 ${pulled}px`} {@attach down} onclose={closed}
  onclick={(e) => { if ((e.target as Element).closest('a[href]')) open = false }}
>
  {#if there}
    <span class="grip" aria-hidden="true"></span>
    <div class="head"><h2 id="switcher">Conversations</h2><button class="plain" onclick={() => { open = false; onnew() }}><Plus />New</button></div>
    <div class="all">
      {#each groups as { state, sessions: list } (state)}
        <section class={state} aria-label={stateLabel[state]}>
          <h3><StateIcon {state} label="" />{stateLabel[state]}</h3>
          {#each list as s (s.id)}<HomeRow {s} {now} touch={false} current={s.id === current} />{/each}
        </section>
      {:else}<p class="quiet">No agent is running in tmux.</p>{/each}
    </div>
    <CloseButton />
    {@render children?.()}
  {/if}
</dialog>

<style>
  .switcher[open] { display: flex; flex-direction: column; overflow: hidden; transition: opacity 0.18s, transform 0.4s var(--spring), translate 0.28s cubic-bezier(0.2, 0.8, 0.2, 1); }
  .switcher[open].pulled { opacity: 1; transform: none; transition: none; }
  .switcher[open].settling { transition: translate 0.2s ease-in; }
  .grip { position: absolute; top: 0.45rem; left: 50%; width: 2.25rem; height: 4px; border-radius: 2px; background: var(--quiet); opacity: 0.6; translate: -50%; }
  .head { justify-content: space-between; }
  .all { min-height: 0; margin: 0 -1.25rem; padding: 0 1.25rem; overflow-y: auto; overscroll-behavior: contain; }
  section + section { margin-top: 1rem; }
  h3 { display: flex; align-items: center; gap: 0.5rem; margin: 0 0 0.25rem; color: var(--quiet); font-size: 0.93rem; font-weight: 600; }
  @media (prefers-reduced-motion: reduce) { .switcher[open], .switcher[open].settling { transition: none; } }
</style>
